plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

import java.util.Properties

android {
    namespace = "com.example.compositorapp"
    compileSdk = 34

    defaultConfig {
        applicationId = "com.example.compositorapp"
        minSdk = 26
        targetSdk = 34
        versionCode = 1
        versionName = "1.0"

        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk {
            abiFilters.add("arm64-v8a")
            abiFilters.add("x86_64")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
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
            java.srcDirs("src/main/java")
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