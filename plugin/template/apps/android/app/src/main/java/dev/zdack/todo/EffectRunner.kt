package dev.zdack.todo

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import uniffi.zdack_app.Call
import uniffi.zdack_app.CallResult
import uniffi.zdack_app.Failure
import uniffi.zdack_app.ServerTodo
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL

/**
 * Executes the HTTP calls the core asks for and translates the outcome back.
 * Pure I/O: it never decides anything. Titles from the server are validated by the bridge.
 */
class EffectRunner(private val baseUrl: String, private val token: String) {

    suspend fun execute(call: Call): CallResult = withContext(Dispatchers.IO) {
        try {
            when (call) {
                is Call.ListTodos -> {
                    val (code, body) = request("GET", "/todos")
                    if (code == 200) CallResult.Todos(parseTodos(body)) else CallResult.Failed(failureFor(code))
                }
                is Call.CreateTodo -> {
                    val json = JSONObject().put("title", call.title).toString()
                    val (code, _) = request("POST", "/todos", json, call.idempotencyKey)
                    if (code == 201 || code == 200) CallResult.Created else CallResult.Failed(failureFor(code))
                }
                is Call.CompleteTodo -> {
                    val (code, _) = request("POST", "/todos/${call.id}/complete", null, call.idempotencyKey)
                    if (code == 204) CallResult.Completed else CallResult.Failed(failureFor(code))
                }
                is Call.ReopenTodo -> {
                    val (code, _) = request("POST", "/todos/${call.id}/reopen", null, call.idempotencyKey)
                    if (code == 204) CallResult.Reopened else CallResult.Failed(failureFor(code))
                }
            }
        } catch (e: IOException) {
            CallResult.Failed(Failure.NETWORK)
        } catch (e: JSONException) {
            CallResult.Failed(Failure.PROTOCOL)
        }
    }

    private fun request(method: String, path: String, body: String? = null, key: String? = null): Pair<Int, String> {
        val conn = URL(baseUrl + path).openConnection() as HttpURLConnection
        try {
            conn.requestMethod = method
            conn.connectTimeout = 10_000
            conn.readTimeout = 10_000
            conn.setRequestProperty("Authorization", "Bearer $token")
            key?.let { conn.setRequestProperty("Idempotency-Key", it) }
            if (body != null) {
                conn.doOutput = true
                conn.setRequestProperty("Content-Type", "application/json")
                conn.outputStream.use { it.write(body.toByteArray()) }
            }
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            val text = stream?.bufferedReader()?.use { it.readText() }.orEmpty()
            return code to text
        } finally {
            conn.disconnect()
        }
    }

    private fun parseTodos(body: String): List<ServerTodo> {
        val array = JSONArray(body)
        return (0 until array.length()).map { i ->
            val o = array.getJSONObject(i)
            ServerTodo(id = o.getLong("id").toUInt(), title = o.getString("title"), done = o.getBoolean("done"))
        }
    }

    private fun failureFor(code: Int): Failure = when (code) {
        401 -> Failure.UNAUTHORIZED
        404 -> Failure.NOT_FOUND
        400, 422 -> Failure.REJECTED
        else -> Failure.SERVER
    }
}
