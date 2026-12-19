// zdack for OpenCode: a thin adapter around the shared hook engine (hooks/zdack_hooks.py).
//
// It lives inside the zdack checkout and finds everything else relative to itself:
// the engine, the rules, the skills and the template. Install: see README.md ("OpenCode").
//
// What it does, in a repository that contains a zdack.toml:
//   system prompt   the zdack rules plus where the skills and the template are
//   /zdack-<step>   one command per skill in zdack.json (spec, feature, verify, gaps, incident, new, review, upgrade)
//   before a tool   spec.rs and the rule files change only after the user replied `zdack approve`
//   after a tool    clippy on the touched crate; failures are appended to the tool output
//   session idle    scripts/verify.sh --quick; while red the agent is told to continue (max 3 times)

import { spawn } from "node:child_process"
import { existsSync, readFileSync } from "node:fs"
import path from "node:path"
import { fileURLToPath } from "node:url"

const ZDACK = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..")
const ENGINE = path.join(ZDACK, "hooks", "zdack_hooks.py")
const META = JSON.parse(readFileSync(path.join(ZDACK, "zdack.json"), "utf8"))
const PYTHON = process.env.ZDACK_PYTHON || "python3"

/** @param {string} start */
function projectRoot(start) {
  let dir = path.resolve(start)
  for (;;) {
    if (existsSync(path.join(dir, "zdack.toml"))) return dir
    const parent = path.dirname(dir)
    if (parent === dir) return undefined
    dir = parent
  }
}

/**
 * Run one engine event. Fails open: any error means "no objection".
 * @param {string} event
 * @param {Record<string, unknown>} payload
 * @returns {Promise<Record<string, any> | undefined>}
 */
function engine(event, payload) {
  return new Promise((resolve) => {
    const child = spawn(PYTHON, [ENGINE, "opencode", event], { stdio: ["pipe", "pipe", "pipe"] })
    let out = ""
    child.stdout.on("data", (chunk) => (out += chunk))
    child.on("error", () => resolve(undefined))
    child.on("close", (code) => {
      try {
        resolve(code === 0 && out.trim() ? JSON.parse(out) : undefined)
      } catch {
        resolve(undefined)
      }
    })
    child.stdin.end(JSON.stringify(payload))
  })
}

function guide() {
  const steps = Object.keys(META.commands)
    .map((name) => `- /zdack-${name}: ${path.join(ZDACK, "skills", name, "SKILL.md")}`)
    .join("\n")
  return [
    `zdack is installed at ${ZDACK}.`,
    `Before Rust work, read the main guide ${path.join(ZDACK, "skills", "zdack", "SKILL.md")} (its references are next to it).`,
    `The reference project is ${path.join(ZDACK, "template")}.`,
    `The steps are skills; the user starts them with these commands, or you read the file and follow it:`,
    steps,
  ].join("\n")
}

/** @type {import("@opencode-ai/plugin").Plugin} */
export const ZdackPlugin = async ({ client, directory }) => {
  /** @type {string | undefined} */
  let rules
  const running = new Set()

  const active = () => projectRoot(directory) !== undefined

  return {
    config: async (config) => {
      config.command ??= {}
      for (const [name, description] of Object.entries(META.commands)) {
        config.command[`zdack-${name}`] = {
          description: `zdack: ${description}`,
          template:
            `Read ${path.join(ZDACK, "skills", name, "SKILL.md")} and follow it exactly. ` +
            `Where it mentions $ARGUMENTS, use the user input below. ` +
            `zdack is installed at ${ZDACK}; the template is ${path.join(ZDACK, "template")}.\n\n` +
            `User input: $ARGUMENTS`,
        }
      }
    },

    "experimental.chat.system.transform": async (_input, output) => {
      if (!active()) return
      rules ??= (await engine("session-start", { cwd: directory }))?.context
      if (rules) output.system.push(`${rules}\n\n${guide()}`)
    },

    "chat.message": async (input, output) => {
      if (!active()) return
      const prompt = output.parts.map((part) => (part.type === "text" ? part.text : "")).join("\n")
      await engine("prompt", { cwd: directory, session_id: input.sessionID, prompt })
    },

    "tool.execute.before": async (input, output) => {
      if (!active()) return
      const result = await engine("pre-tool", {
        cwd: directory,
        session_id: input.sessionID,
        tool_name: input.tool,
        tool_input: output.args,
      })
      if (result?.decision === "deny") throw new Error(result.reason)
    },

    "tool.execute.after": async (input, output) => {
      if (!active()) return
      const result = await engine("post-tool", {
        cwd: directory,
        session_id: input.sessionID,
        tool_name: input.tool,
        tool_input: input.args,
      })
      if (result?.feedback) output.output = `${output.output}\n\n${result.feedback}`
    },

    event: async ({ event }) => {
      if (event.type !== "session.idle" || !active()) return
      const id = event.properties.sessionID
      if (running.has(id)) return
      running.add(id)
      try {
        const session = await client.session.get({ path: { id } })
        if (session.data?.parentID) return // subagents finish into their parent's turn
        const result = await engine("stop", { cwd: directory, session_id: id })
        if (result?.continue) {
          // Not awaited: the prompt resolves only when the agent's next turn ends.
          client.session.prompt({ path: { id }, body: { parts: [{ type: "text", text: result.continue }] } }).catch(() => {})
        } else if (result?.message) {
          await client.tui.showToast({ body: { message: result.message, variant: "warning" } }).catch(() => {})
        }
      } finally {
        running.delete(id)
      }
    },
  }
}
