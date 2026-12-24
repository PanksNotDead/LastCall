plugins { id("com.android.application") }
android {
    namespace = "app.lastcall.admin"
    compileSdk = 36
    defaultConfig {
        applicationId = "app.lastcall.admin"
        minSdk = 26
        targetSdk = 35
        versionCode = 4
        versionName = "0.2.2"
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
    packaging { resources { excludes += "META-INF/**" } }
}
dependencies { implementation("com.github.mwiede:jsch:2.28.2") }
