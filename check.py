#!/usr/bin/env python3
"""Build and test every binding. Run from any directory; requires macOS + Swift 6.2+."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import resource
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parent
BRIDGERTON = ("cargo", "bridgerton")
TARGET = Path(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT, text=True).split('"target_directory":"')[1].split('"')[0])
PACKAGES = ("-p", "bridgerton", "-p", "bridgerton-macros", "-p", "bridge-fixture", "-p", "cargo-bridgerton")


def run(*args, expect_failure=None, expect_crash=False, env={}):
    """Suites run side by side, so a command's output appears whole, once it is done."""
    result = subprocess.run(args, cwd=ROOT, env={**os.environ, **env}, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=600)
    command = "+ " + " ".join(args) + "\n"
    if expect_failure is None:
        print(command + result.stdout, end="", flush=True)
        if result.returncode != 0:
            raise RuntimeError(f"failed: {' '.join(args)}")
    else:
        if result.returncode == 0 or expect_failure not in result.stdout or (expect_crash and result.returncode >= 0):
            raise RuntimeError(f"expected failure containing {expect_failure!r}: {result}")
        print(f"{command}PASS: expected rejection ({expect_failure})", flush=True)


def rust(args):
    run("cargo", "test", *PACKAGES, "--locked")
    run("cargo", "clippy", *PACKAGES, "--all-targets", "--locked", "--", "-D", "warnings")
    run("cargo", "run", "-p", "bridge-fixture", "--bin", "native-ownership", "--locked")


def consumers(args):
    run("python3", "tests/api.py")
    run("python3", "tests/generator.py")
    run("python3", "tests/interface.py")


def swift(args):
    swift = ("swiftc", "-swift-version", "6", "-strict-concurrency=complete", "-warnings-as-errors", "-parse-as-library", "-I", "generated")
    source = (ROOT / "tests/Native.swift").read_text()
    header = (ROOT / "generated/BridgeFFI.h").read_text()
    for name in set(re.findall(r"\bbridgerton_counter_\w+", source)):
        matches = re.findall(r"\b(bridgerton_[0-9a-f]+_" + name + r")\(", header)
        if len(matches) != 1:
            raise RuntimeError(f"expected one qualified fixture symbol for {name}: {matches}")
        source = re.sub(r"\b" + name + r"\b", matches[0], source)
    (ROOT / "generated/Native.swift").write_text(source)
    # Private cache internals are tested in the same Swift source file, without exposing test APIs.
    (ROOT / "generated/BridgeTests.swift").write_text((ROOT / "generated/Bridge.swift").read_text() + (ROOT / "tests/StableCache.swift").read_text())
    run(*swift, "generated/BridgeTests.swift", "generated/Native.swift", "tests/Values.swift", "generated/lib/libbridge_fixture.a", "-o", "generated/native-tests")
    run("generated/native-tests")
    for mode in ("--panic", "--panic-result", "--panic-async"):
        run("generated/native-tests", mode, expect_failure="intentional Rust panic", expect_crash=True)
    run("generated/native-tests", "--invalid-infallible", expect_failure="invalid value length", expect_crash=True)
    run("generated/native-tests", "--consumed-object", expect_failure="object was consumed", expect_crash=True)
    run("generated/native-tests", "--wrong-thread", expect_failure="outside the main thread")
    run(*swift, "-typecheck", "generated/Bridge.swift", "tests/IsolationFailure.swift", expect_failure="main actor-isolated")


def kotlin(args):
    build = ROOT / "generated/kotlin-build"
    run("gradle", "--quiet", "-p", "tests/kotlin", "--project-cache-dir", str(build / "cache"), f"-Pkotlin.project.persistent.dir={build / 'persistent'}", "installDist")
    java = os.path.join(os.environ["JAVA_HOME"], "bin/java") if "JAVA_HOME" in os.environ else "java"
    tests = (java, "-Xcheck:jni", "--enable-native-access=ALL-UNNAMED", "-XX:-CreateCoredumpOnCrash", f"-XX:ErrorFile={build}/crash.log",
             "-Djava.library.path=generated/lib", "-cp", str(build / "install/bridge-check/lib/*"), "NativeKt")
    run(*tests)
    for mode in ("--panic", "--panic-result", "--panic-async"):
        run(*tests, mode, expect_failure="intentional Rust panic", expect_crash=True)
    run(*tests, "--wrong-thread", expect_failure="outside the main thread", expect_crash=True)
    if not args.skip_android:
        run(*BRIDGERTON, "kotlin", "--package", "bridge-fixture", "--out-dir", "generated/android", "--kotlin-package", "town.fixture",
            "--target", "aarch64-linux-android", "--target", "x86_64-linux-android", "--locked")
        for target in ("aarch64-linux-android", "x86_64-linux-android"):
            run("cargo", "clippy", "-p", "bridgerton", "-p", "bridge-fixture", "--lib", "--target", target, "--locked", "--", "-D", "warnings",
                "-A", "clippy::missing_const_for_thread_local")  # Reported there even for a const initializer.


def web(args):
    run(*BRIDGERTON, "web", "--package", "bridge-fixture", "--target", "nodejs", "--out-dir", "../generated/node", "--locked")
    run("cargo", "clippy", "-p", "bridge-fixture", "--lib", "--target", "wasm32-unknown-unknown", "--locked", "--", "-D", "warnings")
    run("node", "tests/node.cjs")
    run("node", "node_modules/typescript/bin/tsc", "--noEmit", "--strict", "--target", "es2022", "--module", "commonjs", "--moduleResolution", "node", "--lib", "es2022,dom,esnext.disposable", "tests/types.ts")
    # Descriptor interpretation must also survive optimizer/LTO transformations.
    lto = {"CARGO_PROFILE_RELEASE_LTO": "true"}
    run(*BRIDGERTON, "web", "--package", "bridge-fixture", "--target", "nodejs", "--out-dir", "../generated/node", "--release", "--locked", env=lto)
    run("node", "tests/node.cjs")
    if not args.skip_browser:
        run(*BRIDGERTON, "web", "--package", "bridge-fixture", "--target", "web", "--out-dir", "../generated/web", "--release", "--locked", env=lto)
        run("node", "tests/browser.cjs")


SUITES = {suite.__name__: suite for suite in (rust, consumers, swift, kotlin, web)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suites", nargs="*", metavar="suite", help=f"which to run, of {', '.join(SUITES)} (default: all)")
    parser.add_argument("--skip-browser", action="store_true", help="omit Chromium (requires the Playwright from package.json)")
    parser.add_argument("--skip-android", action="store_true", help="omit the Android cross-builds (require ANDROID_NDK_HOME)")
    args = parser.parse_args()
    suites = [SUITES[name] for name in args.suites or SUITES]
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    run("cargo", "fmt", "--all", "--", "--check")
    run("cargo", "fetch", "--locked")  # The independent consumer tests run offline.
    # What the suites share is built before they start. They get copies of the libraries, since
    # their own builds replace Cargo's.
    run(*BRIDGERTON, "kotlin", "--package", "bridge-fixture", "--out-dir", "generated/kotlin", "--kotlin-package", "town.fixture", "--locked")
    run(*BRIDGERTON, "swift", "--package", "bridge-fixture", "--out-dir", "generated", "--locked")
    (ROOT / "generated/lib").mkdir(exist_ok=True)
    for library in ("libbridge_fixture.a", "libbridge_fixture.dylib"):
        shutil.copy(TARGET / "debug" / library, ROOT / "generated/lib" / library)
    with ThreadPoolExecutor(len(suites)) as pool:
        running = {suite.__name__: pool.submit(suite, args) for suite in suites}
        failures = {name: suite.exception() for name, suite in running.items() if suite.exception()}
    for name, failure in failures.items():
        print(f"FAIL: {name}: {failure}")
    if failures:
        raise SystemExit(1)
    print("PASS: all requested prototype checks", flush=True)


if __name__ == "__main__":
    main()
