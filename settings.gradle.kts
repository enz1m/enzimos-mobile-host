pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "CompositorApp"
include(":app")
// (the module keeps its name; its folder is android/)
project(":app").projectDir = file("android")
include(":framework-overlay")
include(":keyguard")
