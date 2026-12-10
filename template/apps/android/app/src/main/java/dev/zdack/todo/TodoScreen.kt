package dev.zdack.todo

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.zdack_app.Failure
import uniffi.zdack_app.TitleProblem

/**
 * Draws the `Screen` from the Rust core. Every decision ("is the button enabled?",
 * "show an error?") was already made by the core; this file only renders it.
 */
@Composable
fun TodoScreen(vm: TodoViewModel) {
    val screen by vm.screen.collectAsState()

    Column(Modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        screen.banner?.let { Text(bannerText(it), color = MaterialTheme.colorScheme.error) }

        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedTextField(
                value = screen.draft,
                onValueChange = vm::onDraftChanged,
                isError = screen.draftError != null,
                supportingText = { screen.draftError?.let { Text(draftErrorText(it)) } },
                modifier = Modifier.weight(1f),
            )
            Button(onClick = vm::onSubmit, enabled = screen.canSubmit) { Text("Add") }
        }

        if (screen.loading) CircularProgressIndicator()

        LazyColumn {
            items(screen.items, key = { it.id.toLong() }) { row ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    // Ticking reports a completion, unticking a reopen; the core decides whether
                    // either does anything.
                    Checkbox(
                        checked = row.done,
                        enabled = !row.changing,
                        onCheckedChange = { checked -> if (checked) vm.onComplete(row.id) else vm.onReopen(row.id) },
                    )
                    Text(row.title)
                }
            }
        }
    }
}

// Exhaustive `when` without `else`: a new variant in Rust becomes a compile error here.
private fun bannerText(f: Failure): String = when (f) {
    Failure.NETWORK -> "No connection. Pull to retry."
    Failure.UNAUTHORIZED -> "Please log in again."
    Failure.NOT_FOUND -> "That todo no longer exists."
    Failure.REJECTED -> "The server rejected the input."
    Failure.SERVER -> "Something went wrong on the server."
    Failure.PROTOCOL -> "Unexpected answer from the server."
}

private fun draftErrorText(p: TitleProblem): String = when (p) {
    TitleProblem.EMPTY -> "Please enter a title."
    TitleProblem.TOO_LONG -> "The title is too long."
}
