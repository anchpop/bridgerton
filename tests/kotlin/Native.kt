// The counterpart of tests/Native.swift: the same behaviour through the Kotlin bindings.
import java.io.File
import java.util.concurrent.LinkedBlockingQueue
import kotlin.coroutines.Continuation
import kotlin.coroutines.CoroutineContext
import kotlin.coroutines.EmptyCoroutineContext
import kotlin.coroutines.startCoroutine
import kotlinx.coroutines.*
import kotlinx.coroutines.test.setMain
import town.bridgerton.*
import town.fixture.*

fun require(condition: Boolean, message: String) {
    if (!condition) throw AssertionError(message)
}

inline fun <reified E : Throwable> fails(message: String, body: () -> Unit): E {
    try {
        body()
    } catch (error: Throwable) {
        if (error is E) return error
        throw error
    }
    throw AssertionError("expected ${E::class.simpleName}: $message")
}

/** A main looper like Android's: it posts, and `immediate` runs in place when already on it. */
@OptIn(InternalCoroutinesApi::class)
private object MainLooper : MainCoroutineDispatcher() {
    private val thread = Thread.currentThread()
    private val queue = LinkedBlockingQueue<Runnable>()

    override val immediate = object : MainCoroutineDispatcher() {
        override val immediate get() = this

        override fun isDispatchNeeded(context: CoroutineContext) = Thread.currentThread() !== thread

        override fun dispatch(context: CoroutineContext, block: Runnable) = MainLooper.dispatch(context, block)
    }

    override fun dispatch(context: CoroutineContext, block: Runnable) = queue.put(block)

    fun run(job: Job) {
        job.invokeOnCompletion { queue.put(Runnable {}) }
        while (!job.isCompleted) queue.take().run()
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
fun main(args: Array<String>) {
    Dispatchers.setMain(MainLooper)
    val checks = CoroutineScope(Dispatchers.Main.immediate).async {
        when (val mode = args.firstOrNull()) {
            null -> {
                testNative()
                testValues()
                testStableReturns()
            }
            else -> misuse(mode)
        }
    }
    MainLooper.run(checks)
    checks.getCompleted()
}

/** Each must end the process, or throw out of `main`. */
private suspend fun misuse(mode: String) {
    val counter = Counter()
    when (mode) {
        "--panic" -> counter.panic_now()
        "--panic-result" -> counter.panic_result()
        "--panic-async" -> counter.panic_later()
        // Skip Kotlin's check, as nothing generated can: Rust has its own.
        "--wrong-thread" -> withContext(Dispatchers.IO) { BridgeNative.call(1, ByteArray(8), 8) }
        else -> error("unknown mode $mode")
    }
}

/** Collection is up to the VM, so ask until it happened. */
private fun collected(counter: Counter, live: Long, message: String) {
    repeat(200) {
        if (counter.live_counters() == live) return
        System.gc()
        Thread.sleep(5)
    }
    throw AssertionError("$message: ${counter.live_counters()} live, expected $live")
}

private suspend fun testNative() = coroutineScope {
    fails<IllegalStateException>("first use off the main thread is not possible here") {
        // The first thread to call becomes the main one, so make that this one, then leave it.
        Counter().close()
        withContext(Dispatchers.IO) { Counter() }
    }
    require(BridgeNative.init(ByteArray(32))!!.contains("do not match"), "stale bindings are rejected")
    // A parameter hides a package's first segment, and a failure can be null.
    require(shadowed_names(town = 7, kotlin = 8).use { it.value() } == 7L, "parameters named like packages")
    require(shadowed_pair(kotlin = 8) == Pair(8L, 8L), "a parameter named kotlin")
    require(fails<BridgeFailure>("null error") { null_error() }.value == null, "an error that is null")

    require(echo_text("語 🦀") == "語 🦀", "borrowed text alias")
    require(text_later("owned across suspension") == "owned across suspension", "async borrowed string")
    require(sum_later(listOf(1, 2, 3)) == 6L, "async borrowed slice")
    require(conditional_record(ConditionalRecord(present = 42)).present == 42L, "conditional record")
    require(conditional_enum(ConditionalEnum.Tuple(7)) == ConditionalEnum.Tuple(7), "conditional tuple fields and variants")
    Selection().use {
        require(it.selected() == 7L && it.handle() == 23L, "a method called handle")
    }
    require(keyword_arguments(type = "value", `class` = 7) == "value:7", "keyword argument names")
    require(keyword_value(actor(type = "keyword")).type == "keyword", "keyword field")
    val terms = listOf(Term("語", null))
    require(echo_terms(terms) == terms && echo_terms(null) == null, "Result/Option/Vec aliases")
    require(echo_numbers(listOf(0, 0xffffffff)) == listOf(0, 0xffffffff), "numeric vector alias")
    require(ready_value() == 42L, "a future that is ready at once")

    // Errors.
    Counter.create(initial = 42).use { require(it.value() == 42L, "async factory returns an owned object") }
    require(fails<ReviewErrorException>("constructor") { FallibleFactory() }.error == ReviewError.Offline, "constructor error")
    val counter = Counter()
    require(fails<ReviewErrorException>("getter") { counter.checked_value }.error == ReviewError.Offline, "getter error")
    val card = counter.typed_result(fail = false)
    require(card == counter.sample_card(), "aliased Result success")
    val answer = fails<ReviewErrorException>("typed error") { counter.typed_result(fail = true) }.error
    require(answer == ReviewError.InvalidAnswer(term = "語", attempts = 2), "typed error payload")
    val rejected = fails<ReviewErrorException>("async typed error") { counter.typed_result_later() }.error
    require(rejected == ReviewError.Rejected(card), "async error record payload")
    val io = fails<IoErrorException>("IO error") { counter.io_result() }.error
    require(io.kind == IoErrorKind.NotFound && io.message == "missing test pack", "portable IO error")
    val source = fails<SourceErrorException>("source error") { counter.source_result() }.error
    require(source == SourceError.Read("opaque source"), "opaque error field")
    val plain = fails<BridgeFailure>("string error") { counter.string_error() }
    require(plain.value == "plain error" && plain.message == "plain error", "scalar error payload")
    require(fails<ErrorException>("Error enum") { counter.named_error() }.error == Error.Offline, "a type called Error")
    require(fails<BridgeError>("message") { counter.fail() }.message == "intentional error: 日本語", "message transport")

    // Callbacks.
    counter.optional_progress(null)
    var calls = 0
    counter.optional_progress { message, percent ->
        require(message == "Loading" && percent == 50f, "optional callback payload")
        calls++
    }
    counter.aliased_observer { require(it == counter.value(), "aliased callback") }
    require(calls == 1 && counter.aliased_object(counter) == counter.value(), "aliased object")
    counter.observe_three { number, text, flag -> require(number == 42L && text == "three" && flag, "three arguments") }
    require(counter.platform_value() == 42L, "native conditional signature")
    require(counter.conditional_getter == 17L, "cfg_attr activates getter annotation")
    collected(counter, 1, "initial object count")
    counter.observe { value ->
        require(counter.value() == value, "callback can reenter the same object")
        counter.clear_observer()
    }
    require(counter.add(7) == 7L, "sync result")
    require(counter.add(0) == 7L, "the callback unregistered itself")
    require(counter.label() == "Bridge 語 — 7", "UTF-8 result")
    // What a callback throws is an uncaught exception of the main thread, and an error in Rust.
    var uncaught: Throwable? = null
    val handler = Thread.currentThread().uncaughtExceptionHandler
    Thread.currentThread().setUncaughtExceptionHandler { _, error -> uncaught = error }
    fails<BridgeError>("a throwing callback") { emit_many({ error("thrown in a callback") }, 1) }
    Thread.currentThread().uncaughtExceptionHandler = handler
    require(uncaught?.message == "thrown in a callback", "callback exceptions are not lost")

    // Objects.
    counter.snapshot().use { require(it.value() == 7L, "inferred object return transport") }
    counter.snapshot_later().use { require(it.value() == 7L, "async object return") }
    Snapshot.create(91).use { require(it.value() == 91L && it.doubled == 182L, "factory without constructor; getter") }
    require(counter.triple_value(TripleValue(Triple(42, "three", true))) ==
        NameShadow.TripleValue(TripleValue(Triple(42, "three", true))), "three-field tuple and same-name enum case")
    require(fails<BridgeError>("shared budget") { counter.return_budget() }.message!!.contains("length"), "nested return budget is shared")
    require(counter.echo_bytes(byteArrayOf(0, -128, -1)).contentEquals(byteArrayOf(0, -128, -1)), "byte values")
    val audio = ByteArray(100_000) { -83 }
    require(counter.echo_bytes(audio).contentEquals(audio), "audio-sized byte buffer round trip")
    require(counter.nested_bytes().map { it.toList() } == listOf(listOf<Byte>(0, -128, -1), listOf()), "nested byte values")

    val live = counter.live_counters()
    val owned = Counter().also { it.add(19) }
    require(counter.consume(owned) == 19L, "by-value object argument")
    require(counter.live_counters() == live, "consumed wrapper does not retain the Rust object")
    require(fails<IllegalStateException>("consumed") { owned.value() }.message!!.contains("consumed"), "a consumed object says so")
    owned.close()
    require(counter.consume_optional(null) == null && counter.consume_optional(Counter()) == 0L, "optional object argument")
    require(counter.consume_later(Counter()) == 0L, "async owns moved object")
    require(counter.consume_with_card(card, Counter()) == card.id, "a value and an object")

    // An argument that can't be written stops the call: nothing before it was handed over.
    Counter().use { kept ->
        fails<IllegalStateException>("same object twice") { counter.try_consume_two(kept, kept) }
        require(kept.value() == 0L, "an object survives a call that was never made")
    }
    require(counter.live_counters() == live, "rejected arguments leak nothing")
    val lost = Counter()
    fails<BridgeError>("card id") { counter.consume_with_card(card.copy(id = -1), lost) }
    require(lost.value() == 0L, "an unwritable number keeps the object")
    val self = Counter()
    fails<BridgeError>("moving a borrowed object") { self.consume(self) }
    lost.close()
    require(counter.live_counters() == live, "a failed move still releases")
    malformedArgument(counter)
    closedWhileWriting(counter)
    require(counter.live_counters() == live, "a rejected call releases the objects it was given")

    var saved: Counter? = null
    counter.emit_object {
        saved = it
        require(counter.value() == 7L, "object callback can reenter its sender")
    }
    require(saved!!.value() == 0L && counter.live_counters() == live + 1, "callback object outlives invocation")
    require(counter.consume(saved) == 0L, "callback object can be passed back by value")
    counter.emit_objects { first, label, last ->
        require(label == "objects" && counter.consume(first) == 0L, "consume inside callback")
        saved = last
    }
    require(saved.value() == 0L, "second callback object retained")
    saved.close()
    saved.close()
    counter.emit_optional_object(false) { require(it == null, "null callback object") }
    counter.emit_optional_object(true) { it!!.close() }
    require(counter.live_counters() == live, "closing is idempotent and immediate")
    val undecodable = fails<BridgeError>("callback decoding") {
        counter.emit_invalid_objects { _, _, _ -> throw AssertionError("invalid callback must not run") }
    }
    require(undecodable.message!!.contains("decode"), "callback decode failure reaches Rust")
    collected(counter, live, "partial callback failure releases decoded and unclaimed objects")
    fails<BridgeError>("aggregate callback bytes") {
        counter.emit_large_strings { _, _ -> throw AssertionError("oversized callback must not run") }
    }

    val objects = counter.object_list()
    require(objects.map { it.value() } == listOf(1L, 2L, 3L), "returned object array")
    require(counter.live_counters() == live + 3, "Kotlin owns every returned object")
    objects.forEach { it.close() }
    require(counter.live_counters() == live, "closing releases all handles")
    counter.optional_object(true)!!.close()
    require(counter.optional_object(false) == null, "absent object")
    val nested = counter.nested_objects()
    require(nested.size == 2 && nested[0] == null && nested[1]!!.value() == 0L, "nested optional objects")
    nested[1]!!.close()
    require(counter.nested_values() == listOf(listOf("one"), listOf(), listOf("two")), "nested values keep their transport")
    counter.objects_later().forEach { it.close() }
    require(counter.live_counters() == live, "nested and async handles released")
    rejectedSequence(counter)
    collected(counter, live, "a decoding failure releases claimed and unclaimed objects")
    many_objects(1_000)
    collected(counter, live, "unreachable objects are released on the main thread")

    testAsync(counter)

    Uploads(UploadSettings("notes", 1.5, 0.25f, Long.MAX_VALUE, Long.MIN_VALUE, 255, 65_535, Int.MIN_VALUE, Quality.High)).use {
        require(it.settings.limit == Long.MAX_VALUE && it.settings.quality == Quality.High, "constructor from a record")
        require(it.settings == it.settings.copy(), "every width of number")
        require(it.upload(byteArrayOf(1, 2), listOf("a" to "1", "b" to "2")) == "2:a=1&b=2", "async text from pairs")
        require(fails<BridgeError>("empty upload") { it.upload(ByteArray(0), listOf()) }.message == "nothing to upload", "async message")
    }
    require(Uploads.describe(Quality.Low) == "Low", "associated function with an enum class")
    counter.close()
    println("PASS: Kotlin calls, errors, callbacks and reentrancy, ownership, collection, and async cancellation")
}

/** An export's position, for calls no generated function makes. Run from the repository's root. */
private fun export(name: String): Int =
    Regex("fun `$name`.*\n.*?bridgeCall\\((\\d+)\\)").find(File("generated/kotlin/Bridge.kt").readText())!!.groupValues[1].toInt()

/** A value Rust can't decode comes before an owned object, which Rust frees all the same. */
private fun malformedArgument(counter: Counter) {
    val moved = Counter()
    fails<BridgeError>("malformed card") {
        bridgeCall(export("consume_with_card")) { w ->
            w.borrow(counter)
            w.value { w.u8(9) }
            w.move(moved)
        }
    }
    fails<IllegalStateException>("moved") { moved.value() }
}

/** Writing a value runs the app's iterator, which closes the object written before it. */
private fun closedWhileWriting(counter: Counter) {
    val receiver = Counter()
    val cards = object : AbstractList<Card?>() {
        override val size = 1
        override fun get(index: Int): Card? = null.also { receiver.close() }
    }
    fails<IllegalStateException>("closed by a later argument") { receiver.echo_cards(cards) }
    require(counter.value() == 7L, "and the call was never made")

    // Closed while on its way into a call that isn't made, it's still released once unreachable.
    val live = counter.live_counters()
    abandonedMove()
    collected(counter, live, "an object closed while moving")
}

private fun abandonedMove() {
    val moving = Counter()
    fails<IllegalStateException>("a later argument") {
        bridgeCall(export("consume")) { w ->
            w.move(moving)
            moving.close()
            error("a later argument")
        }
    }
}

/** Converting the second of three objects fails. */
private fun rejectedSequence(sender: Counter) {
    var seen = 0
    fails<BridgeError>("second object") {
        bridgeCall(export("object_list")) { it.borrow(sender) }.list {
            val counter = Counter(it.handle())
            if (++seen == 2) throw BridgeError("intentional")
            counter
        }
    }
}

private suspend fun testAsync(counter: Counter) = coroutineScope {
    // Infallible async methods still supply their result after cancellation.
    val late = CompletableDeferred<Long>()
    val nonthrowing = launch { late.complete(counter.value_later(30)) }
    delay(5)
    require(counter.active_operations() == 1L, "infallible call suspended")
    nonthrowing.cancel()
    require(late.await() == 7L, "cancelled infallible call finishes")
    require(counter.active_operations() == 0L, "its future is released")
    val early = CompletableDeferred<Long>()
    launch {
        coroutineContext.cancel()
        early.complete(counter.value_later(1))
    }
    require(early.await() == 7L, "an infallible call in a cancelled coroutine finishes")

    // Even where coming back to the caller is another dispatch.
    for (dispatcher in listOf(Dispatchers.Main, Dispatchers.IO)) {
        val kept = CompletableDeferred<Long>()
        launch(dispatcher) {
            coroutineContext.cancel()
            kept.complete(counter.value_later(1))
        }
        require(kept.await() == 7L, "a cancelled infallible call finishes on $dispatcher")
    }
    val jobless = CompletableDeferred<Long>()
    suspend { ready_value() }.startCoroutine(Continuation(EmptyCoroutineContext) { jobless.completeWith(it) })
    require(jobless.await() == 42L, "a coroutine without a Job")

    // A future that wakes itself takes turns with the rest of the main thread.
    var turns = 0
    val other = launch { while (true) { turns++; yield() } }
    spin(100)
    other.cancel()
    require(turns >= 50, "a self-waking future starved the main thread: $turns turns")

    // Signals follow the coroutine, and never cancel the caller's.
    val stoppedEarly = CompletableDeferred<Boolean>()
    launch {
        coroutineContext.cancel()
        stoppedEarly.complete(counter.abortable_wait(60_000))
    }
    require(stoppedEarly.await(), "a cancelled coroutine supplies an aborted signal")
    val parent = AbortController()
    val signal = parent.signal()
    val stopped = CompletableDeferred<Boolean>()
    val job = launch { stopped.complete(counter.abortable_wait(60_000, signal)) }
    val sibling = async { counter.abortable_wait(40, signal) }
    delay(5)
    withContext(Dispatchers.IO) { job.cancel() }
    require(stopped.await(), "cancellation reaches infallible Rust")
    require(!signal.aborted(), "cancellation does not abort the parent")
    require(!sibling.await(), "a sibling sharing the parent finishes normally")
    val grouped = List(3) { async { counter.abortable_wait(60_000, signal) } }
    delay(5)
    parent.abort()
    require(grouped.awaitAll().all { it }, "a parent's abort reaches all children")
    require(counter.active_operations() == 0L, "cooperative cancellation releases futures")
    require(!counter.abortable_wait(1), "omitting a signal still completes")

    AbortController().use { token ->
        require(counter.add_later(3, 10, token.signal()) == 10L, "a non-Send future resumes after a background wake")
        val cancelled = AbortController()
        supervisorScope {
            val explicit = async { counter.add_later(100, 60, cancelled.signal()) }
            delay(5)
            require(counter.active_operations() == 1L, "operation suspended")
            cancelled.abort()
            cancelled.abort()
            require(fails<BridgeError>("abort") { explicit.await() }.message == "operation aborted", "portable cancellation")
        }
        require(counter.active_operations() == 0L, "an explicit abort drops future state")

        val automatic = async { counter.add_later(100, 60, token.signal()) }
        delay(5)
        automatic.cancelAndJoin()
        require(automatic.isCancelled, "a fallible call throws CancellationException")
        require(counter.active_operations() == 0L, "cancellation drops the future on the main thread")
        require(counter.value() == 10L, "cancelled calls did not mutate state")
        require(!token.signal().aborted(), "nor abort their caller's controller")

        // Cancelling from inside a Rust call must not poll in the middle of it.
        val nested = async { counter.add_later(100, 60_000, token.signal()) }
        delay(5)
        counter.observe { nested.cancel() }
        counter.add(0)
        counter.clear_observer()
        nested.join()
        require(counter.active_operations() == 0L, "reentrant cancellation")

        List(24) { index -> async { counter.add_later(1, (index % 5).toLong(), token.signal()) } }.awaitAll()
        require(counter.value() == 34L, "all interleaved operations completed")
    }
    require(withContext(Dispatchers.IO) { counter.value_later(1) } == 34L, "async calls find the main thread themselves")
    delay(80)
    require(counter.value() == 34L && counter.active_operations() == 0L, "late wakeups are harmless")
}
