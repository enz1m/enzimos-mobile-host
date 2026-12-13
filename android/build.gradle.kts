plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

import java.util.Properties

android {
    namespace = "dev.enzim.mobile"
    compileSdk = 34

    defaultConfig {
        applicationId = "dev.enzim.mobile"
        minSdk = 26
        targetSdk = 34
        // grows with every commit, so an update always replaces the copy installed before it
        val commits = providers.exec {
            commandLine("git", "rev-list", "--count", "HEAD")
            isIgnoreExitValue = true
        }.standardOutput.asText.get().trim().toIntOrNull() ?: 1
        versionCode = commits
        versionName = "0.1.$commits"

        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk {
            abiFilters.add("arm64-v8a")
            abiFilters.add("x86_64")
        }
    }

    // Release signing: a properties file outside the repositories (storeFile, storePassword,
    // keyAlias, keyPassword), named by ENZ_ANDROID_SIGNING. Without it a release build is signed
    // with the debug key (local builds only: the release scripts refuse such an APK)
    val signingFile = System.getenv("ENZ_ANDROID_SIGNING")?.let { file(it) }?.takeIf { it.exists() }
    signingConfigs {
        if (signingFile != null) {
            create("release") {
                val p = Properties()
                signingFile.inputStream().use { p.load(it) }
                storeFile = file(p.getProperty("storeFile"))
                storePassword = p.getProperty("storePassword")
                keyAlias = p.getProperty("keyAlias")
                keyPassword = p.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            signingConfig = if (signingFile != null) signingConfigs.getByName("release") else signingConfigs.getByName("debug")
            isMinifyEnabled = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    // (release builds would run Android's lint first; it fails on newer JDKs, and debug builds
    // never ran it)
    lint {
        checkReleaseBuilds = false
        abortOnError = false
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    kotlinOptions {
        jvmTarget = "1.8"
    }
    
    sourceSets {
        getByName("main") {
            jniLibs.srcDir("src/main/rust/target/jniLibs")
            // Explicitly include Java sources for our helper classes
            java.srcDirs("src/main/java", "../keyguard/src/main/java")
        }
    }
}

dependencies {
    // No AndroidX dependencies needed for NativeActivity
}

// NEW, ROBUST CODE - USE THIS INSTEAD

// Custom task to build Rust code using cargo-ndk
tasks.register<Exec>("cargoBuild") {
    val targetAbi = "arm64-v8a"
    val outputDir = "target/jniLibs"
    
    // Get Android SDK path from local.properties
    val localProperties = Properties()
    val localPropertiesFile = rootProject.file("local.properties")
    if (localPropertiesFile.exists()) {
        localProperties.load(localPropertiesFile.inputStream())
    }
    val sdkDir = localProperties.getProperty("sdk.dir") ?: System.getenv("ANDROID_HOME") ?: "${System.getProperty("user.home")}/Android/Sdk"
    // cargo-ndk picks the NDK (and its linkers) from ANDROID_NDK_HOME
    val ndkDir = localProperties.getProperty("ndk.dir") ?: System.getenv("ANDROID_NDK_HOME")

    // Set the full command line arguments for the cargo ndk build
    commandLine(
        "cargo", "ndk",
        "-t", targetAbi,
        "-o", outputDir,
        "build", "--release" // Building in release mode is recommended for performance
    )

    // Set the working directory where the command will be executed
    workingDir = file("src/main/rust")
    
    // Set environment variables for Slint Android backend
    environment("ANDROID_HOME", sdkDir)
    environment("ANDROID_SDK_ROOT", sdkDir)
    environment("ANDROID_JAR", "$sdkDir/platforms/android-34/android.jar")
    if (ndkDir != null) environment("ANDROID_NDK_HOME", ndkDir)

    // Optional: Add logging to see that the task is actually running during the build
    doFirst {
        println("--- Executing cargo build for ABI: $targetAbi ---")
        println("--- ANDROID_HOME: $sdkDir ---")
    }
}

tasks.named("preBuild") {
    dependsOn(tasks.named("cargoBuild"))
}