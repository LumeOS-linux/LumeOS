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

rootProject.name = "LumeConnect"
// Lume (com.lume.connect): :app, with the mark and parts in :brand and the routines, their widgets
// and panel in :routines. :widgets is the last com.lume.widgets, which only hands its routines over.
include(":sdk", ":brand", ":routines", ":app", ":widgets")
include(":universal")
include(":universal-dev")
