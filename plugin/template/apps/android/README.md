# Android shell (Kotlin + Jetpack Compose)

A thin shell around `app-core`. It draws the `Screen` the Rust core returns, forwards user
input as `UiEvent`s and executes the `HttpEffect`s the core asks for. **No business rule lives
in Kotlin.** Read `references/shell-kotlin.md` in the zdack skill for the rules.

> Status: the Rust bridge and the generated Kotlin bindings are built and tested by
> `scripts/verify.sh`. The Kotlin/Compose files in this folder are a starting point and are
> not compiled by `verify.sh`; build them with Android Studio / Gradle.

## Files

| File | Role |
|---|---|
| `TodoViewModel.kt` | Holds the Rust `App`, sends events, publishes the `Screen`, runs effects |
| `EffectRunner.kt` | HTTP only: `Call` → request, response → `CallResult` |
| `TodoScreen.kt` | Compose UI: renders `Screen`, nothing else |
| `MainActivity.kt` | Wiring |

## Build the Rust library for Android

```bash
cargo install cargo-ndk
rustup target add aarch64-linux-android x86_64-linux-android
cargo ndk -t arm64-v8a -t x86_64 -o apps/android/app/src/main/jniLibs build -p bindings --release
```

## Generate the Kotlin bindings

```bash
cargo build -p bindings
cargo run -p bindgen --bin uniffi-bindgen -- generate \
  --library target/debug/libzdack_app.so --language kotlin \
  --out-dir apps/android/app/src/main/java
```

This writes `uniffi/zdack_app/zdack_app.kt`. Never edit it by hand: change the Rust types
and regenerate. (On macOS the library is `libzdack_app.dylib`.)

## Gradle (app module, excerpt)

```kotlin
android {
    defaultConfig { minSdk = 24 }
    buildFeatures { compose = true }
}

kotlin {
    compilerOptions {
        allWarningsAsErrors = true
    }
}

dependencies {
    implementation("net.java.dev.jna:jna:<version>@aar")      // required by UniFFI
    implementation(platform("androidx.compose:compose-bom:<version>"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:<version>")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:<version>")
}
```

`AndroidManifest.xml` needs `<uses-permission android:name="android.permission.INTERNET" />`.
For the local demo server over plain HTTP, also allow cleartext traffic to `10.0.2.2`.

## Kotlin Multiplatform instead of Android-only

For iOS + Android from one Kotlin codebase, use a UniFFI Kotlin Multiplatform generator
(Gobley, or Ubique's `uniffi-kotlin-multiplatform-bindings`) instead of the plain Kotlin
generator above. The Rust side does not change.
