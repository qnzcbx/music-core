import com.android.build.api.variant.LibraryAndroidComponentsExtension

buildscript {
    repositories {
        google()
        mavenCentral()
    }
    dependencies {
        classpath("com.android.tools.build:gradle:9.3.1")
        classpath("org.jetbrains.kotlin:kotlin-gradle-plugin:2.2.10")
    }
}

allprojects {
    repositories {
        google()
        mavenCentral()
    }
}

// Tauri Android 库默认编译 SDK 36，本工程统一使用已安装的 SDK 37。
project(":tauri-android") {
    plugins.withId("com.android.library") {
        extensions.configure<LibraryAndroidComponentsExtension> {
            finalizeDsl { library -> library.compileSdk = 37 }
        }
    }
}

tasks.register("clean").configure {
    delete("build")
}

