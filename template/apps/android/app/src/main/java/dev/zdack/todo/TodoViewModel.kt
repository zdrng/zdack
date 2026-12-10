package dev.zdack.todo

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import uniffi.zdack_app.App
import uniffi.zdack_app.HttpEffect
import uniffi.zdack_app.Screen
import uniffi.zdack_app.UiEvent
import java.util.UUID

/**
 * The only "logic" in Kotlin: forward events to the Rust core, publish the screen it
 * returns, execute the effects it asks for. No business rule lives here.
 */
class TodoViewModel(private val runner: EffectRunner) : ViewModel() {
    private val app = App()
    private val _screen = MutableStateFlow(app.screen())

    /** Draw exactly this. */
    val screen: StateFlow<Screen> = _screen.asStateFlow()

    init {
        send(UiEvent.Started)
    }

    fun onDraftChanged(text: String) = send(UiEvent.DraftChanged(text))

    /** A fresh key per press. The runner reuses it if it retries the same call. */
    fun onSubmit() = send(UiEvent.SubmitPressed(UUID.randomUUID().toString()))

    fun onComplete(id: UInt) = send(UiEvent.CompletePressed(id, UUID.randomUUID().toString()))

    fun onReopen(id: UInt) = send(UiEvent.ReopenPressed(id, UUID.randomUUID().toString()))

    fun onRefresh() = send(UiEvent.RefreshPressed)

    private fun send(event: UiEvent) {
        // `dispatch` only throws BridgeException for shell bugs (e.g. a malformed key).
        val update = app.dispatch(event)
        _screen.value = update.screen
        update.effects.forEach(::execute)
    }

    private fun execute(effect: HttpEffect) {
        viewModelScope.launch {
            val result = runner.execute(effect.call)
            send(UiEvent.HttpDone(effect.requestId, result))
        }
    }

    override fun onCleared() {
        app.close()
    }
}
