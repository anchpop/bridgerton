//! The JVM's way in: one entry point takes an export's position and its argument frame, and
//! answers with a single byte array. Object handles and callback IDs are numbers in both.
//! Rust reaches back through three static methods of the same Kotlin object.
use super::*;
use jni_sys::{
    JNI_OK, JNI_VERSION_1_6, JNIEnv, JavaVM, jbyteArray, jclass, jint, jmethodID, jstring, jvalue,
};
use std::{ffi::CStr, ptr::null_mut, sync::OnceLock};

struct Host {
    vm: *mut JavaVM,
    class: jclass,
    invoke: jmethodID,
    release: jmethodID,
    wake: jmethodID,
}
// The VM, a global reference, and method IDs belong to the process, not to a thread.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}
static HOST: OnceLock<Host> = OnceLock::new();

/// A thread this library attached must detach before it exits, or the VM aborts.
struct Attached;
impl Attached {
    fn new() -> Self {
        let vm = host().vm;
        let status =
            unsafe { ((**vm).v1_4.AttachCurrentThreadAsDaemon)(vm, &mut null_mut(), null_mut()) };
        assert_eq!(status, JNI_OK, "attaching a thread to the JVM");
        Self
    }
}
impl Drop for Attached {
    fn drop(&mut self) {
        let vm = host().vm;
        unsafe { ((**vm).v1_1.DetachCurrentThread)(vm) };
    }
}
// Wakers run on Rust's own threads. Each attaches once and stays attached until it exits.
thread_local!(static ATTACHED: Attached = Attached::new());

impl Host {
    unsafe fn env(&self) -> *mut JNIEnv {
        let mut env = null_mut();
        let mut get =
            || unsafe { ((**self.vm).v1_2.GetEnv)(self.vm, &mut env, JNI_VERSION_1_6) == JNI_OK };
        if !get() {
            ATTACHED.with(|_| ());
            assert!(get(), "an attached thread has a JNI environment");
        }
        env.cast()
    }

    /// The Kotlin methods handle their own exceptions; one that escapes (out of memory, say)
    /// has nowhere to go.
    unsafe fn check(env: *mut JNIEnv) {
        unsafe {
            if ((**env).v1_2.ExceptionCheck)(env) {
                ((**env).v1_1.ExceptionDescribe)(env);
                std::process::abort();
            }
        }
    }
    unsafe fn notify(&self, method: jmethodID, id: u64) {
        unsafe {
            let env = self.env();
            let arguments = [jvalue { j: id as i64 }];
            ((**env).v1_1.CallStaticVoidMethodA)(env, self.class, method, arguments.as_ptr());
            Self::check(env);
        }
    }
}

fn host() -> &'static Host {
    HOST.get().expect("bridgerton: the JVM is not initialized")
}

extern "C" fn invoke(callback: usize, arguments: BridgeResult) -> u8 {
    let host = host();
    unsafe {
        let env = host.env();
        let arguments = [
            jvalue { j: callback as i64 },
            jvalue {
                j: arguments.handle as i64,
            },
            jvalue {
                i: arguments.value as i32,
            },
        ];
        let accepted = ((**env).v1_1.CallStaticBooleanMethodA)(
            env,
            host.class,
            host.invoke,
            arguments.as_ptr(),
        );
        Host::check(env);
        accepted.into()
    }
}
extern "C" fn release(callback: usize) {
    unsafe { host().notify(host().release, callback as u64) }
}
extern "C" fn wake(task: u64) {
    unsafe { host().notify(host().wake, task) }
}

/// The fixed exports every library has, first in the table. `BridgeRuntime.kt` names their
/// positions, and the generated objects and functions follow.
const BUILTINS: [Thunk; 4] = [
    |frame| unsafe { bridgerton_task_poll(frame.read(), wake, frame.read()) },
    |frame| unsafe { bridgerton_task_free(frame.read()) },
    |frame| unsafe { returns::bridgerton_sequence_next(frame.read()) },
    |frame| unsafe { returns::bridgerton_sequence_free(frame.read()) },
];

struct Interface {
    exports: Vec<Thunk>,
    fingerprint: [u8; 32],
}
fn interface() -> &'static Interface {
    static INTERFACE: OnceLock<Interface> = OnceLock::new();
    INTERFACE.get_or_init(|| {
        let definition = crate::exports::definition().expect("invalid bridge definitions");
        Interface {
            exports: definition.thunks(BUILTINS),
            fingerprint: crate::kotlin::fingerprint(&definition),
        }
    })
}

unsafe fn read_bytes(env: *mut JNIEnv, array: jbyteArray, len: jint) -> Vec<u8> {
    let mut bytes = vec![0u8; len as usize];
    unsafe {
        ((**env).v1_1.GetByteArrayRegion)(env, array, 0, len, bytes.as_mut_ptr().cast());
    }
    bytes
}

/// Checks the thread and the interface before any other call, and returns what is wrong.
/// # Safety
/// Called by the JVM for `BridgeNative.init`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_town_bridgerton_BridgeNative_init(
    env: *mut JNIEnv,
    class: jclass,
    expected: jbyteArray,
) -> jstring {
    unsafe {
        let problem = if !adopt_main_thread() {
            Some(c"bridgerton: first used outside the main thread")
        } else if read_bytes(env, expected, 32) != interface().fingerprint {
            Some(
                c"bridgerton: Kotlin bindings do not match the Rust library; regenerate the bindings",
            )
        } else {
            None
        };
        if let Some(problem) = problem {
            return ((**env).v1_1.NewStringUTF)(env, problem.as_ptr());
        }
        HOST.get_or_init(|| {
            let mut vm = null_mut();
            ((**env).v1_1.GetJavaVM)(env, &mut vm);
            let class = ((**env).v1_1.NewGlobalRef)(env, class);
            let method = |name: &CStr, signature: &CStr| {
                let id =
                    ((**env).v1_1.GetStaticMethodID)(env, class, name.as_ptr(), signature.as_ptr());
                // A shrinker removed or renamed it: the error names the missing method.
                Host::check(env);
                id
            };
            Host {
                vm,
                class,
                invoke: method(c"invoke", c"(JJI)Z"),
                release: method(c"release", c"(J)V"),
                wake: method(c"wake", c"(J)V"),
            }
        });
        null_mut()
    }
}

/// The answer is a 32-byte header (status, value, handle, stable hash) and the returned bytes.
/// # Safety
/// Called by the JVM for `BridgeNative.call`, whose frame must match the export's arguments.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_town_bridgerton_BridgeNative_call(
    env: *mut JNIEnv,
    _class: jclass,
    export: jint,
    frame: jbyteArray,
    len: jint,
) -> jbyteArray {
    require_main_thread();
    unsafe {
        let frame = read_bytes(env, frame, len);
        let result = interface().exports[export as usize](&mut Frame::new(&frame, invoke, release));
        let mut header = [0u8; 32];
        header[..4].copy_from_slice(&result.status.to_be_bytes());
        header[4..8].copy_from_slice(&result.value.to_be_bytes());
        header[8..16].copy_from_slice(&(result.handle as u64).to_be_bytes());
        header[16..24].copy_from_slice(&result.hash_lo.to_be_bytes());
        header[24..].copy_from_slice(&result.hash_hi.to_be_bytes());
        let data = result.data;
        let array = ((**env).v1_1.NewByteArray)(env, (header.len() + data.len) as jint);
        // Without memory for the answer, the pending OutOfMemoryError is the answer.
        if !array.is_null() {
            let set = (**env).v1_1.SetByteArrayRegion;
            set(env, array, 0, header.len() as jint, header.as_ptr().cast());
            if data.len > 0 {
                set(
                    env,
                    array,
                    header.len() as jint,
                    data.len as jint,
                    data.data.cast(),
                );
            }
        }
        bridgerton_buffer_free(data);
        array
    }
}
