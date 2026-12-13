plugins { id("com.android.application") }

android {
    namespace = "dev.enzim.mobile.keyguard"
    compileSdk = 34
    defaultConfig {
        minSdk = 30
        targetSdk = 34
    }
    buildTypes {
        release {
            signingConfig = project(":app").extensions.getByType<com.android.build.api.dsl.ApplicationExtension>()
                .buildTypes.getByName("release").signingConfig
        }
    }
    lint { checkReleaseBuilds = false }
}
