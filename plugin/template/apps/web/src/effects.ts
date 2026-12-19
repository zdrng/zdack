/**
 * Executes the HTTP calls the core asks for and translates the outcome back.
 * Pure I/O: it never decides anything. Titles from the server are validated by the bridge;
 * this file only checks that the answer has the shape the bridge's types declare.
 */
import type { Call, CallResult, Failure, ServerTodo } from "./bridge/zdack_app.js";

/** Where the API is and who is asking. */
export interface Api {
  readonly baseUrl: string;
  readonly token: string;
}

const TIMEOUT_MS = 10_000;

/** Runs one call. Never throws: every outcome, a lost connection too, is a `CallResult`. */
export async function execute(api: Api, call: Call): Promise<CallResult> {
  switch (call.type) {
    case "ListTodos": {
      const response = await send(api, "GET", "/todos");
      if (response === "Network") return failed("Network");
      return response.status === 200 ? todos(await body(response)) : failed(failureFor(response.status));
    }
    case "CreateTodo": {
      const response = await send(api, "POST", "/todos", call.idempotencyKey, { title: call.title });
      if (response === "Network") return failed("Network");
      return response.status === 201 ? { type: "Created" } : failed(failureFor(response.status));
    }
    case "CompleteTodo": {
      const response = await send(api, "POST", `/todos/${String(call.id)}/complete`, call.idempotencyKey);
      if (response === "Network") return failed("Network");
      return response.status === 204 ? { type: "Completed" } : failed(failureFor(response.status));
    }
    case "ReopenTodo": {
      const response = await send(api, "POST", `/todos/${String(call.id)}/reopen`, call.idempotencyKey);
      if (response === "Network") return failed("Network");
      return response.status === 204 ? { type: "Reopened" } : failed(failureFor(response.status));
    }
  }
}

async function send(
  api: Api,
  method: "GET" | "POST",
  path: string,
  idempotencyKey?: string,
  json?: unknown,
): Promise<Response | "Network"> {
  const headers = new Headers({ Authorization: `Bearer ${api.token}` });
  if (idempotencyKey !== undefined) headers.set("Idempotency-Key", idempotencyKey);
  if (json !== undefined) headers.set("Content-Type", "application/json");
  try {
    return await fetch(api.baseUrl + path, {
      method,
      headers,
      body: json === undefined ? null : JSON.stringify(json),
      signal: AbortSignal.timeout(TIMEOUT_MS),
      credentials: "omit",
      cache: "no-store",
    });
  } catch {
    return "Network"; // no connection, a timeout, or the request was blocked
  }
}

/** The body as JSON, or `undefined` if it is not JSON (or the connection broke while reading). */
async function body(response: Response): Promise<unknown> {
  try {
    return (await response.json()) as unknown;
  } catch {
    return undefined;
  }
}

/** A `GET /todos` body, in exactly the shape `ServerTodo[]` declares, or a protocol failure. */
function todos(json: unknown): CallResult {
  if (!Array.isArray(json)) return failed("Protocol");
  const items: ServerTodo[] = [];
  for (const entry of json as unknown[]) {
    const todo = serverTodo(entry);
    if (todo === undefined) return failed("Protocol");
    items.push(todo);
  }
  return { type: "Todos", items };
}

function serverTodo(entry: unknown): ServerTodo | undefined {
  if (typeof entry !== "object" || entry === null) return undefined;
  const { id, title, done } = entry as Record<string, unknown>;
  // `id` is a u32 in the bridge: anything else would make the bridge refuse the event.
  const isU32 = typeof id === "number" && Number.isInteger(id) && id >= 0 && id <= 0xffff_ffff;
  if (!isU32 || typeof title !== "string" || typeof done !== "boolean") return undefined;
  return { id, title, done };
}

function failureFor(status: number): Failure {
  if (status === 401) return "Unauthorized";
  if (status === 404) return "NotFound";
  if (status === 400 || status === 422) return "Rejected";
  return "Server";
}

function failed(failure: Failure): CallResult {
  return { type: "Failed", failure };
}
