package dev.zdack.todo

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.viewModels
import androidx.compose.material3.MaterialTheme
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory

class MainActivity : ComponentActivity() {
    // Demo values: 10.0.2.2 is the host machine from the Android emulator.
    // Real app: base URL from build config, token from secure storage after login.
    private val vm: TodoViewModel by viewModels {
        viewModelFactory { initializer { TodoViewModel(EffectRunner("http://10.0.2.2:3000", "alice-token")) } }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent { MaterialTheme { TodoScreen(vm) } }
    }
}
