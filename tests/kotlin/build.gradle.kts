// The generated bindings on a desktop JVM: `gradle installDist`, then run its jars.
plugins {
    kotlin("jvm") version "2.5.0"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.11.0")
    // Only for `Dispatchers.setMain`: a desktop JVM has no main dispatcher.
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.11.0")
}

val generated = rootDir.resolve("../../generated")
layout.buildDirectory = generated.resolve("kotlin-build")

kotlin {
    compilerOptions { allWarningsAsErrors = true }
    sourceSets.main {
        kotlin.setSrcDirs(listOf(rootDir, generated.resolve("kotlin")))
        kotlin.include("*.kt")
    }
}

application { mainClass = "NativeKt" }
