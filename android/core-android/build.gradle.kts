plugins {
    alias(libs.plugins.android.library)
    alias(libs.plugins.kotlin.android)
}

android {
    namespace = "io.github.bartkrauler.regenschirm.core"
    compileSdk = 35

    defaultConfig {
        minSdk = 26
        consumerProguardFiles("consumer-rules.pro")
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "consumer-rules.pro")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    api(libs.jna) {
        // Generated UniFFI bindings link against JNA's Android AAR.
        artifact {
            type = "aar"
        }
    }
    implementation(libs.androidx.datastore.preferences)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.work.runtime.ktx)
    testImplementation(libs.junit)
    // Host JNA jar (the Android AAR has no desktop libjnidispatch.so).
    testImplementation("net.java.dev.jna:jna:5.17.0")
}

// --- Rust: UniFFI bindings + native libraries via cargo-ndk -----------------

// Prefer the rustup-managed cargo (with Android targets) when present.
val cargoBin: String = System.getenv("CARGO")
    ?: file("${System.getProperty("user.home")}/.cargo/bin/cargo")
        .takeIf { it.isFile }?.absolutePath
    ?: "cargo"

val rustFfiDir = rootProject.file("../crates/regenschirm-ffi")
val rustCoreSrcDir = rootProject.file("../crates/regenschirm-core/src")
val rustPoFile = rootProject.file("../po/de.po")
val generatedUniffiDir = layout.buildDirectory.dir("generated/uniffi").get().asFile
val jniLibsDir = layout.projectDirectory.dir("src/main/jniLibs").asFile

val sdkDir: File? = System.getenv("ANDROID_HOME")?.let { file(it) }
    ?: System.getenv("ANDROID_SDK_ROOT")?.let { file(it) }
    ?: file("${System.getProperty("user.home")}/Android/Sdk")

fun ndkHome(): File? {
    System.getenv("ANDROID_NDK_HOME")?.let { return file(it) }
    val ndkDir = sdkDir?.resolve("ndk") ?: return null
    return ndkDir.listFiles()?.filter { it.isDirectory }?.maxByOrNull { it.name }
}

val buildFfiHostLib = tasks.register<Exec>("buildFfiHostLib") {
    description = "Builds the host cdylib the bindings are generated from."
    commandLine(
        cargoBin, "build", "--quiet",
        "--manifest-path", rustFfiDir.resolve("Cargo.toml").absolutePath,
    )
    inputs.dir(rustFfiDir.resolve("src"))
    inputs.dir(rustCoreSrcDir)
    inputs.file(rustFfiDir.resolve("Cargo.toml"))
    inputs.file(rustFfiDir.resolve("Cargo.lock"))
    inputs.file(rustPoFile)
    outputs.file(rustFfiDir.resolve("target/debug/libregenschirm_ffi.so"))
}

val generateUniFfiBindings = tasks.register<Exec>("generateUniFfiBindings") {
    description = "Generates Kotlin bindings from the regenschirm-ffi cdylib."
    dependsOn(buildFfiHostLib)
    val library = rustFfiDir.resolve("target/debug/libregenschirm_ffi.so")
    commandLine(
        cargoBin, "run", "--quiet",
        "--manifest-path", rustFfiDir.resolve("Cargo.toml").absolutePath,
        "--bin", "uniffi-bindgen", "--",
        "generate",
        "--library", library.absolutePath,
        "--language", "kotlin",
        "--out-dir", generatedUniffiDir.absolutePath,
        "--no-format",
    )
    inputs.files(rustFfiDir.resolve("src/lib.rs"))
    outputs.dir(generatedUniffiDir)
}

android.sourceSets.named("main").configure {
    java.srcDir(generatedUniffiDir)
}

tasks.withType<org.jetbrains.kotlin.gradle.tasks.KotlinCompile>().configureEach {
    dependsOn(generateUniFfiBindings)
}

// JVM unit tests exercise the UniFFI defaults through the host cdylib.
tasks.withType<org.gradle.api.tasks.testing.Test>().configureEach {
    dependsOn(buildFfiHostLib)
    val hostLibDir = rustFfiDir.resolve("target/debug").absolutePath
    systemProperty("jna.library.path", hostLibDir)
    systemProperty("java.library.path", hostLibDir)
}

// Usage: ./gradlew :app:assembleDebug -PrustAbi=arm64-v8a  (faster local builds)
val rustAbis: List<String> = (project.findProperty("rustAbi") as? String)
    ?.split(",")?.map { it.trim() }?.filter { it.isNotEmpty() }
    ?: listOf("arm64-v8a", "armeabi-v7a", "x86_64")

val buildRustJni = tasks.register<Exec>("buildRustJni") {
    description = "Builds libregenschirm_ffi.so for Android ABIs with cargo-ndk."
    val args = mutableListOf(cargoBin, "ndk")
    rustAbis.forEach { args += listOf("-t", it) }
    args += listOf(
        "-o", jniLibsDir.absolutePath,
        "build", "--release",
        "--manifest-path", rustFfiDir.resolve("Cargo.toml").absolutePath,
    )
    commandLine(args)
    environment("ANDROID_HOME", sdkDir?.absolutePath ?: "")
    ndkHome()?.let { environment("ANDROID_NDK_HOME", it.absolutePath) }
    inputs.dir(rustFfiDir.resolve("src"))
    inputs.dir(rustCoreSrcDir)
    inputs.file(rustFfiDir.resolve("Cargo.toml"))
    inputs.file(rustFfiDir.resolve("Cargo.lock"))
    inputs.file(rustPoFile)
    inputs.property("rustAbis", rustAbis)
    outputs.dir(jniLibsDir)
}

// Package the Rust libraries whenever JNI libs are merged into an APK/AAB.
tasks.matching { it.name.contains("JniLib", ignoreCase = true) }.configureEach {
    dependsOn(buildRustJni)
}
tasks.matching { it.name.startsWith("merge") && it.name.contains("NativeLibs") }.configureEach {
    dependsOn(buildRustJni)
}
