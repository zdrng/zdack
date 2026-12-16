# Shell profile: Kotlin + Jetpack Compose

The Kotlin shell renders, forwards and executes. Nothing else. The template's
`apps/android` is the reference (`TodoViewModel.kt`, `EffectRunner.kt`, `TodoScreen.kt`).

## Responsibilities

| Allowed | Not allowed |
|---|---|
| Draw `Screen` exactly as received | Decide whether a button is enabled or input is valid |
| Send `UiEvent`s for user actions | Filter, sort or transform business data |
| Execute `HttpEffect`s, map status codes to `CallResult` | Retry with a new idempotency key |
| Send every `CallResult` back, in the order it arrives | Cancel, drop or reorder answers (the core decides which are stale) |
| Generate random UUIDs for idempotency keys | Keep its own copy of business state |
| Platform concerns: navigation, permissions, storage of the auth token | Call the server outside an `HttpEffect` |

If the UI needs information the `Screen` does not have, add it to `ViewModel` in `app-core` (with a property), not to Kotlin.

## Code rules

- **Generated code is read-only.** `uniffi/zdack_app/*.kt` is regenerated from Rust; never edit it.
- **Exhaustive `when` without `else`** over every generated sealed class and enum (`Call`, `CallResult`, `Failure`, `TitleProblem`). A new Rust variant then becomes a Kotlin compile error.
- **No `!!`, no `lateinit`**, no platform types leaking into state. Prefer `val` and immutable data.
- **Own UI-only values as value classes** with a private constructor and a parsing factory:
  ```kotlin
  @JvmInline
  value class ScreenName private constructor(val value: String) {
      companion object {
          fun parse(raw: String): ScreenName? = raw.trim().takeIf { it.isNotEmpty() }?.let(::ScreenName)
      }
  }
  ```
  For `data class`es with a private constructor, add `@ConsistentCopyVisibility`; older Kotlin versions expose the constructor through `copy()`.
- **One `App` per screen scope**, created in a `ViewModel`, closed in `onCleared()`.
- **Effects run in `viewModelScope`**, results go back through `dispatch` on the main thread.

## Strictness

- `kotlin { compilerOptions { allWarningsAsErrors = true } }` and explicit API mode for library modules.
- detekt with a strict configuration in CI.
- Architecture tests with Konsist (written as unit tests), e.g.:
  - only `EffectRunner` may import `java.net` / HTTP client packages
  - only the `ViewModel` may reference `uniffi.zdack_app.App`
  - Composables may only import `Screen`/`TodoRow`/enums from the bindings, not `App`
- UI tests: screenshot tests for each `Screen` state you care about (loading, empty, error banner, draft error).

## What zdack guarantees here, and what not

Guaranteed by the core and its spec: every decision the UI shows. Not guaranteed: layout, accessibility, the HTTP client, Android itself. Keep the shell small enough to review by eye.
