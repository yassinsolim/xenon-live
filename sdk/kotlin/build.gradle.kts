// Builds and tests the Kotlin client on a PC. An app compiles the sources itself: see docs/INTEGRATION.md.
//   gradle -p sdk/kotlin test
plugins {
    kotlin("jvm") version "2.0.21"
}

repositories {
    mavenCentral()
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_11
        allWarningsAsErrors = true
    }
}

java {
    sourceCompatibility = JavaVersion.VERSION_11
    targetCompatibility = JavaVersion.VERSION_11
}

dependencies {
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    compileOnly("org.json:json:20240303") // Android has its own
    testImplementation("org.json:json:20240303")
    testImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
    testImplementation(kotlin("test-junit"))
}

// What needs Android: compiled if there is an SDK, so that it is known to.
val androidJar = System.getenv("ANDROID_HOME")?.let { home ->
    File(home, "platforms").listFiles().orEmpty().map { File(it, "android.jar") }.filter { it.exists() }.maxOrNull()
}
if (androidJar != null) {
    val android by sourceSets.creating {
        compileClasspath += files(androidJar)
    }
    kotlin.target.compilations.run { getByName("android").associateWith(getByName("main")) } // what is internal
    tasks.check { dependsOn(android.classesTaskName) }
}

tasks.test {
    // The library of jni/, for JniTest.
    System.getenv("XENON_LIVE_TEST_JNI")?.let { inputs.file(it) }
    inputs.property("server", System.getenv("XENON_LIVE_TEST_URL") ?: "")
    testLogging {
        events("passed", "skipped", "failed")
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
    }
}
