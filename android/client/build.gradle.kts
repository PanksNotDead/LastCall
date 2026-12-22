plugins { id("com.android.application") }
android {
    namespace = "app.lastcall.client"
    compileSdk = 36
    defaultConfig {
        applicationId = "app.lastcall.client"
        minSdk = 26
        targetSdk = 35
        versionCode = 2
        versionName = "0.2.0"
    }
    sourceSets["main"].java.srcDir("../ui")
    compileOptions { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }
    signingConfigs {
        System.getenv("KEYSTORE_FILE")?.takeIf { it.isNotEmpty() }?.let { f ->
            create("release") { storeFile = file(f); storePassword = System.getenv("KEYSTORE_PASSWORD"); keyAlias = "lastcall"; keyPassword = System.getenv("KEYSTORE_PASSWORD") }
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "rules.pro")
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
        }
    }
    splits { abi { isEnable = true; reset(); include("arm64-v8a", "armeabi-v7a", "x86_64"); isUniversalApk = false } }
}

