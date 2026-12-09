"""A scripted model endpoint for the end-to-end hook tests (see run.py).

Speaks just enough of four wire protocols: OpenAI chat completions (OpenCode, Mistral Vibe),
OpenAI Responses (Codex), Anthropic Messages (Claude Code) and Gemini generateContent
(Gemini CLI). Every request is appended as one JSON line to $MOCK_LOG.

The script is read from $MOCK_SCENARIO on every request: a list of steps, each a map
{"<tool name>": {arguments}, ...}. Step n is used when the newest user message has been
followed by n tool results; the first tool name the harness offers is called. When the
steps run out the model answers "done".

    python3 mock_llm.py <port>
"""

import json
import os
import re
import sys
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG = os.environ.get("MOCK_LOG", "mock.log")
SCENARIO = os.environ.get("MOCK_SCENARIO", "scenario.json")


def tool_plan():
    try:
        with open(SCENARIO) as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def offered_tools(body: dict) -> list[str]:
    names = []
    for t in body.get("tools") or []:
        if "function" in t and isinstance(t["function"], dict):
            names.append(t["function"].get("name"))
        elif "name" in t:
            names.append(t["name"])
        for fd in t.get("functionDeclarations") or t.get("function_declarations") or []:
            names.append(fd.get("name"))
    return [n for n in names if n]


MARKERS = ('"role": "tool"', '"function_call_output"', '"custom_tool_call_output"', '"tool_result"', '"functionResponse"')


def tool_results_since_user(body: dict) -> int:
    items = body.get("messages") or body.get("input") or body.get("contents") or []
    count = 0
    for item in reversed(items if isinstance(items, list) else []):
        s = json.dumps(item)
        if any(m in s for m in MARKERS):
            count += 1
        elif item.get("role") == "user" or (item.get("type") == "message" and item.get("role") == "user"):
            break
    return count


def decide(body: dict):
    plan = tool_plan()
    steps = plan if isinstance(plan, list) else ([plan] if plan else [])
    step = tool_results_since_user(body)
    if step < len(steps):
        offered = offered_tools(body)
        for name, args in steps[step].items():
            if name in offered:
                return ("tool", name, args)
    return ("text", "done", None)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def body(self) -> dict:
        n = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(n) if n else b"{}"
        try:
            return json.loads(raw or b"{}")
        except ValueError:
            return {}

    def send_json(self, obj, status=200):
        data = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def start_sse(self):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("connection", "close")
        self.end_headers()
        self.close_connection = True

    def sse(self, data, event=None):
        chunk = (f"event: {event}\n" if event else "") + f"data: {data if isinstance(data, str) else json.dumps(data)}\n\n"
        self.wfile.write(chunk.encode())
        self.wfile.flush()

    def do_GET(self):
        if "models" in self.path:
            return self.send_json({"object": "list", "data": [{"id": "m", "object": "model", "owned_by": "mock"}], "models": []})
        self.send_json({})

    def do_HEAD(self):
        self.send_response(200)
        self.end_headers()

    def do_POST(self):
        body = self.body()
        action = decide(body)
        with open(LOG, "a") as f:
            f.write(json.dumps({"t": time.time(), "path": self.path, "action": action[:2], "body": body}) + "\n")
        path = self.path.split("?")[0]
        if path.endswith("/chat/completions"):
            return self.chat(body, action)
        if path.endswith("/responses"):
            return self.openai_responses(body, action)
        if path.endswith("/messages/count_tokens"):
            return self.send_json({"input_tokens": 10})
        if path.endswith("/messages"):
            return self.anthropic(body, action)
        if "generateContent" in path or "streamGenerateContent" in path:
            return self.gemini(body, action, stream="stream" in path)
        if path.endswith("countTokens"):
            return self.send_json({"totalTokens": 10})
        self.send_json({"error": f"unknown path {self.path}"}, 404)

    # ── OpenAI chat completions ──
    def chat(self, body, action):
        cid = "chatcmpl-" + uuid.uuid4().hex[:8]
        base = {"id": cid, "object": "chat.completion.chunk", "created": int(time.time()), "model": body.get("model", "m")}
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        if action[0] == "tool":
            msg = {"role": "assistant", "content": None, "tool_calls": [{"id": "call_" + uuid.uuid4().hex[:8], "type": "function", "function": {"name": action[1], "arguments": json.dumps(action[2])}}]}
            finish = "tool_calls"
        else:
            msg = {"role": "assistant", "content": action[1]}
            finish = "stop"
        if not body.get("stream"):
            return self.send_json({**base, "object": "chat.completion", "choices": [{"index": 0, "message": msg, "finish_reason": finish}], "usage": usage})
        self.start_sse()
        if action[0] == "tool":
            tc = msg["tool_calls"][0]
            self.sse({**base, "choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [{"index": 0, **tc}]}, "finish_reason": None}]})
        else:
            self.sse({**base, "choices": [{"index": 0, "delta": {"role": "assistant", "content": action[1]}, "finish_reason": None}]})
        self.sse({**base, "choices": [{"index": 0, "delta": {}, "finish_reason": finish}], "usage": usage})
        self.sse("[DONE]")

    # ── OpenAI Responses ──
    def openai_responses(self, body, action):
        rid = "resp_" + uuid.uuid4().hex[:8]
        self.start_sse()
        resp = {"id": rid, "object": "response", "created_at": int(time.time()), "status": "in_progress", "model": body.get("model", "m"), "output": []}
        self.sse({"type": "response.created", "response": resp}, "response.created")
        if action[0] == "tool":
            tools = {t.get("name"): t for t in body.get("tools") or []}
            spec = tools.get(action[1], {})
            if spec.get("type") == "custom":
                item = {"type": "custom_tool_call", "id": "ctc_1", "call_id": "call_" + uuid.uuid4().hex[:8], "name": action[1], "input": action[2]["input"], "status": "completed"}
            else:
                item = {"type": "function_call", "id": "fc_1", "call_id": "call_" + uuid.uuid4().hex[:8], "name": action[1], "arguments": json.dumps(action[2]), "status": "completed"}
        else:
            item = {"type": "message", "id": "msg_1", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": action[1], "annotations": []}]}
        self.sse({"type": "response.output_item.added", "output_index": 0, "item": item}, "response.output_item.added")
        self.sse({"type": "response.output_item.done", "output_index": 0, "item": item}, "response.output_item.done")
        done = {**resp, "status": "completed", "output": [item], "usage": {"input_tokens": 10, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 5, "output_tokens_details": {"reasoning_tokens": 0}, "total_tokens": 15}}
        self.sse({"type": "response.completed", "response": done}, "response.completed")

    # ── Anthropic Messages ──
    def anthropic(self, body, action):
        mid = "msg_" + uuid.uuid4().hex[:8]
        if action[0] == "tool":
            block = {"type": "tool_use", "id": "toolu_" + uuid.uuid4().hex[:8], "name": action[1], "input": action[2]}
            stop = "tool_use"
        else:
            block = {"type": "text", "text": action[1]}
            stop = "end_turn"
        message = {"id": mid, "type": "message", "role": "assistant", "model": body.get("model", "m"), "content": [], "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 10, "output_tokens": 1}}
        if not body.get("stream"):
            return self.send_json({**message, "content": [block], "stop_reason": stop})
        self.start_sse()
        self.sse({"type": "message_start", "message": message}, "message_start")
        if block["type"] == "text":
            self.sse({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}, "content_block_start")
            self.sse({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": block["text"]}}, "content_block_delta")
        else:
            self.sse({"type": "content_block_start", "index": 0, "content_block": {**block, "input": {}}}, "content_block_start")
            self.sse({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": json.dumps(block["input"])}}, "content_block_delta")
        self.sse({"type": "content_block_stop", "index": 0}, "content_block_stop")
        self.sse({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 5}}, "message_delta")
        self.sse({"type": "message_stop"}, "message_stop")

    # ── Gemini ──
    def gemini(self, body, action, stream):
        if action[0] == "tool":
            part = {"functionCall": {"name": action[1], "args": action[2]}}
        else:
            part = {"text": action[1]}
        resp = {"candidates": [{"content": {"role": "model", "parts": [part]}, "finishReason": "STOP", "index": 0}], "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "totalTokenCount": 15}, "modelVersion": "mock"}
        if not stream:
            return self.send_json(resp)
        self.start_sse()
        self.sse(resp)


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8765
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
