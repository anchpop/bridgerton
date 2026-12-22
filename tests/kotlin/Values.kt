// The counterpart of tests/Values.swift and tests/StableCache.swift.
import kotlin.time.Instant
import town.bridgerton.*
import town.fixture.*

suspend fun testValues() {
    val counter = Counter()
    val card = counter.sample_card()
    require(card.term == Term("語 🦀", "language") && card.alternatives == listOf(Term("言葉", null)), "nested UTF-8 records")
    require(card.state == ReviewState.New && card.tags == listOf("日本語", ""), "enum and list")
    require(counter.echo_alias(card) == card, "aliased value conversion")
    require(counter.maybe_card(card) == card && counter.maybe_card(null) == null, "optional value")
    require(counter.cards == listOf(card), "collection getter")
    val nested = listOf(listOf(null, card), listOf())
    require(counter.echo_nested(nested) == nested, "async nested nullable collections")
    val state = ReviewState.Learning(steps = 0xffffffff, due = null)
    val revised = counter.revise_card(card, state)
    require(revised == card.copy(id = card.id + 1, state = state, starred = true), "two value inputs")
    require(counter.echo_cards(listOf(null, revised, card)) == listOf(null, revised, card), "nested collections")
    require(counter.echo_cards(listOf()).isEmpty(), "empty collection")
    for (value in listOf(ReviewState.New, ReviewState.Learning(0, "tomorrow"), ReviewState.Known("語"), ReviewState.Pair(7, false))) {
        require(counter.echo_state(value) == value, "all enum payload forms")
    }
    require(counter.rename_card(card, "a\u0000b").term.text == "a\u0000b", "embedded NUL and String input")
    AbortController().use { token ->
        require(counter.card_later(revised, token.signal()).state == ReviewState.Known("remembered"), "async owned data")
        token.abort()
        val error = fails<BridgeError>("aborted") { counter.card_later(revised, token.signal()) }
        require(error.message == "operation aborted", "data future cancellation")
    }
    fails<BridgeError>("empty text") { counter.revise_card(card.copy(term = Term("", null)), state) }
    val tree = Tree.Record(TreeRecord(Tree.Next(Tree.Pair(Pair(Tree.Leaf(7), true)))))
    require(counter.echo_tree(tree) == tree, "recursive enum through a record, optional, and pair")
    val mutual = MutualA.Next(MutualB.Next(MutualA.End))
    require(counter.echo_mutual(mutual) == mutual, "mutually recursive enums")
    val chain = Chain_UInt32.Link(1, Chain_UInt32.Link(2, Chain_UInt32.End))
    require(counter.echo_chain(chain) == chain, "generic recursive enum")
    val collection = CollectionTree.Map(mapOf("nested" to CollectionTree.Children(listOf(CollectionTree.Set(setOf(CollectionTree.Leaf(3)))))))
    require(counter.echo_collection_tree(collection) == collection, "recursive collections; cases called Map and Set")
    val wire = Envelope_WireState(WireState.InProgress(3))
    require(counter.echo_wire_state(wire) == wire && counter.maybe_wire_state(null) == null, "generic record and tagged enum")
    val pairs = listOf("a" to Term("b", null), "c" to null)
    require(echo_pairs(pairs) == pairs, "pairs with optional halves")
    require(echo_link(Link(1, Link(2, null))) == Link(1, Link(2, null)), "recursive record")
    require(counter.echo_indices(listOf(0, Long.MAX_VALUE)) == listOf(0, Long.MAX_VALUE), "u64 up to the largest Long")
    fails<BridgeError>("negative u64") { counter.echo_indices(listOf(-1)) }
    fails<BridgeError>("oversized u32") { counter.set_value(0x1_0000_0000) }
    fails<BridgeError>("negative u32") { counter.set_value(-1) }
    fails<BridgeError>("too many items") { counter.echo_cards(List(BRIDGE_MAX_ITEMS + 1) { null }) }
    counter.close()
    testCodec()
    println("PASS: Kotlin records, enums, nested collections, checked numbers, golden bytes, and malformed values")
}

private fun encoded(write: (BridgeWriter) -> Unit): List<Int> =
    BridgeWriter().let { write(it); it.bytes.take(it.size).map { byte -> byte.toInt() and 0xff } }

private fun reader(vararg bytes: Int) = BridgeReader(ByteArray(bytes.size) { bytes[it].toByte() })

private fun testCodec() {
    val golden = intArrayOf(1, 0, 0, 0, 1, 0, 0, 0, 3, 0xe8, 0xaa, 0x9e)
    require(encoded { w -> w.optional(listOf("語")) { w.list(it) { w.string(it) } } } == golden.toList(), "shared golden vector")
    for (end in golden.indices) {
        fails<BridgeError>("truncated at $end") {
            val r = reader(*golden.copyOf(end))
            r.optional { r.list { r.string() } }
        }
    }
    val map = intArrayOf(0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 2)
    require(encoded { w -> w.map(mapOf(1L to 2)) { w.u32(it.key); w.optional(it.value) { w.u16(it) } } } == map.toList(), "map vector")
    require(reader(*map).let { r -> r.map({ r.u32() }) { r.optional { r.u16() } } } == mapOf(1L to 2), "optional map values")
    fails<BridgeError>("duplicate key") { reader(0, 0, 0, 2, 5, 0, 5, 1).let { r -> r.map({ r.u8() }) { r.boolean() } } }
    fails<BridgeError>("duplicate element") { reader(0, 0, 0, 2, 5, 5).let { r -> r.set { r.u8() } } }
    for (bits in listOf(0L, Long.MIN_VALUE, 0x7ff0000000000000, 0x7ff8000000001234)) {
        val bytes = encoded { it.f64(Double.fromBits(bits)) }.toIntArray()
        require(reader(*bytes).f64().toRawBits() == bits, "floating-point bits survive exactly")
    }
    require(encoded { it.u8(1); it.i16(-2) } == listOf(1, 255, 254), "pair vector")
    val time = Instant.fromEpochSeconds(-1, 123_456_789)
    val instant = intArrayOf(255, 255, 255, 255, 255, 255, 255, 255, 7, 91, 205, 21)
    require(encoded { it.instant(time) } == instant.toList() && reader(*instant).instant() == time, "timestamp vector")
    require(reader(255, 255, 255, 254, 255, 255, 255, 254).let { it.i32() == -2 && it.u32() == 0xfffffffeL }, "signedness")
    require(reader(128, 128, 255, 254, 255, 254).let { it.i8() == -128 && it.u8() == 128 && it.i16() == -2 && it.u16() == 65_534 }, "small integers")
    for ((value, write) in listOf<Pair<Int, BridgeWriter.(Int) -> Unit>>(
        256 to BridgeWriter::u8, 128 to BridgeWriter::i8, 65_536 to BridgeWriter::u16, 32_768 to BridgeWriter::i16, -1 to BridgeWriter::u8,
    )) {
        fails<BridgeError>("$value out of range") { encoded { it.write(value) } }
    }
    fails<BridgeError>("boolean tag") { reader(2).boolean() }
    fails<BridgeError>("optional tag") { reader(2).let { r -> r.optional { r.u8() } } }
    fails<BridgeError>("length") { reader(255, 255, 255, 255).let { r -> r.list { r.u8() } } }
    fails<BridgeError>("u64 past Long") { reader(128, 0, 0, 0, 0, 0, 0, 0).u64() }
    fails<BridgeError>("too many items") { encoded { w -> w.list(List(256) { List(256) { false } }) { w.list(it) { w.boolean(it) } } } }
    BridgeWriter().let { w ->
        val half = ByteArray(BRIDGE_MAX_BYTES / 2)
        fails<BridgeError>("too many bytes") { w.value { w.bytes(half); w.bytes(half) } }
        require(w.size <= BRIDGE_MAX_BYTES, "the limit holds while writing, not only afterwards")
    }
    fails<BridgeError>("too long a string") { BridgeWriter().let { w -> w.value { w.string("a".repeat(BRIDGE_MAX_BYTES + 1)) } } }
    fails<BridgeError>("nesting") { deep(BridgeBudget()) }
    // A header (status 0), then what a `ReviewState` or a `u8` might have been.
    fun answer(vararg bytes: Int) = BridgeResult(ByteArray(32) + ByteArray(bytes.size) { bytes[it].toByte() }, BridgeBudget())
    fails<BridgeError>("trailing bytes") { answer(1, 2).value { it.u8() } }
}

private fun deep(budget: BridgeBudget): Unit = budget.nested { deep(budget) }

fun testStableReturns() {
    val counter = Counter()
    val first = counter.stable_card
    require(counter.stable_card === first, "equal content is the same instance")
    require(counter.stable_optional() == null && counter.stable_optional() == null, "stable None")
    counter.set_value(7)
    require(counter.stable_card.id == 7L && counter.stable_optional()?.id == 7L, "Rust state is still observed")
    counter.set_value(0)
    require(counter.stable_card === first && counter.stable_optional() == null, "restored state")
    val calls = stable_calls()
    val term = stable_term("same")
    require(stable_term("same") === term && stable_calls() == calls + 2, "Rust executes on cache hits")
    for (i in 1..15) stable_term("$i")
    require(stable_term("same") === term, "sixteen results are kept")
    stable_term("16")
    require(stable_term("same").let { it == term && it !== term }, "then the oldest is dropped")
    val poster = stable_bytes(1)
    require(poster!!.contentEquals(byteArrayOf(1, 2, 3)) && stable_bytes(0) == null, "strong optional bytes")
    for (i in 2L..40L) stable_bytes(i)
    require(stable_bytes(1) === poster, "strong results stay")
    require(stable_number(42) == 42L && stable_text("語") == "語" && stable_text("語") == "語", "stable scalars")
    require(stable_result("result") == "result", "stable Result")
    repeat(2) {
        fails<BridgeError>("stable error") { stable_result("") }
        require(fails<ReviewErrorException>("typed") { stable_typed_result(true) }.error == ReviewError.Offline, "stable typed error")
    }
    require(stable_typed_result(false).text == "typed", "stable typed Result success")
    stable_unit()
    counter.close()
    println("PASS: stable Kotlin results keep their identity, and errors are never cached")
}
