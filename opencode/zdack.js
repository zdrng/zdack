// zdack for OpenCode: a thin adapter around `zdack hook`, the hooks every agent shares.
//
// It lives inside the zdack checkout and finds the rules, the skills and the template relative
// to itself. The `zdack` command must be on the PATH, at the version in zdack.json; this plugin
// never installs it. Install: see README.md ("Install").
//
// What it does, in a repository that contains a zdack.toml:
//   system prompt   the zdack rules plus where the skills and the template are
//   /zdack-<step>   one command per skill in zdack.json (spec, feature, verify, gaps, incident, new, review, upgrade)
//   before a tool   spec.rs and the rule files change only after the user replied `zdack approve`
//   after a tool    clippy on the touched crate; failures are appended to the tool output
//   session idle    scripts/verify.sh --quick; while red the agent is told to continue (max 3 times)
//
// When zdack is missing, is another version or fails, every hook says so: a tool call is
// refused with the reason, the other hooks show it as an error toast (and in the tool output
// or the system prompt where there is one). Nothing fails silently. Outside a zdack project this
// plugin does nothing, also without zdack; the shell-based adapters refuse watched tools everywhere.

import { spawn } from "node:child_process"
import { existsSync, readFileSync } from "node:fs"
import path from "node:path"
import { fileURLToPath } from "node:url"

const ZDACK = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..")
const META = JSON.parse(readFileSync(path.join(ZDACK, "zdack.json"), "utf8"))
const NOT_INSTALLED = `zdack is not installed (no zdack command on the PATH); the README explains how to install it: ${META.repository}#install`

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
 * Run one hook event. Resolves to the hook's answer ({} for none), or to { failed: reason }
 * when zdack is missing, refuses to run (another version) or fails.
 * @param {string} event
 * @param {Record<string, unknown>} payload
 * @returns {Promise<Record<string, any>>}
 */
function engine(event, payload) {
  return new Promise((resolve) => {
    const child = spawn("zdack", ["hook", "--expect-version", META.version, "opencode", event], { stdio: ["pipe", "pipe", "pipe"] })
    let out = ""
    let err = ""
    child.stdout.on("data", (chunk) => (out += chunk))
    child.stderr.on("data", (chunk) => (err += chunk))
    child.stdin.on("error", () => {}) // the process is gone; "close" reports why
    child.on("error", (e) => resolve({ failed: e.code === "ENOENT" ? NOT_INSTALLED : `zdack could not start: ${e.message}` }))
    child.on("close", (code) => {
      if (code !== 0) return resolve({ failed: err.trim() || `zdack hook opencode ${event} exited with code ${code}` })
      try {
        resolve(out.trim() ? JSON.parse(out) : {})
      } catch {
        resolve({ failed: `zdack hook opencode ${event} answered with invalid JSON` })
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
  /** The prompts this plugin sent: never the user's `zdack approve` (they quote verify.sh's output). */
  const sent = new Set()

  const active = () => projectRoot(directory) !== undefined
  /** @param {string} message */
  const warn = (message) => client.tui.showToast({ body: { message, variant: "error" } }).catch(() => {})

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
      if (rules === undefined) {
        const result = await engine("session-start", { cwd: directory })
        if (result.failed) {
          await warn(result.failed)
          output.system.push(`The zdack hooks cannot run, so spec.rs and the rule files are not protected: ${result.failed}. Tell the user.`)
          return
        }
        rules = result.context
      }
      if (rules) output.system.push(`${rules}\n\n${guide()}`)
    },

    "chat.message": async (input, output) => {
      if (!active()) return
      const prompt = output.parts.map((part) => (part.type === "text" ? part.text : "")).join("\n")
      if (sent.delete(prompt)) return
      // A subagent's prompt is written by the agent, never by the user: it never approves.
      const session = await client.session.get({ path: { id: input.sessionID } }).catch(() => undefined)
      if (!session?.data) return warn("zdack could not look up this session: a `zdack approve` in it does not count")
      if (session.data.parentID) return
      const result = await engine("prompt", { cwd: directory, session_id: input.sessionID, prompt })
      if (result.failed) await warn(result.failed)
    },

    "tool.execute.before": async (input, output) => {
      if (!active()) return
      const result = await engine("pre-tool", {
        cwd: directory,
        session_id: input.sessionID,
        tool_name: input.tool,
        tool_input: output.args,
      })
      if (result.failed) throw new Error(result.failed) // fail closed: no check, no tool call
      if (result.decision === "deny") throw new Error(result.reason)
    },

    "tool.execute.after": async (input, output) => {
      if (!active()) return
      const result = await engine("post-tool", {
        cwd: directory,
        session_id: input.sessionID,
        tool_name: input.tool,
        tool_input: input.args,
      })
      const feedback = result.failed ?? result.feedback
      if (feedback) output.output = `${output.output}\n\n${feedback}`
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
        if (result.failed) {
          await warn(result.failed)
        } else if (result.continue) {
          sent.add(result.continue)
          // Not awaited: the prompt resolves only when the agent's next turn ends.
          client.session.prompt({ path: { id }, body: { parts: [{ type: "text", text: result.continue }] } }).catch(() => {})
        } else if (result.message) {
          await client.tui.showToast({ body: { message: result.message, variant: "warning" } }).catch(() => {})
        }
      } finally {
        running.delete(id)
      }
    },
  }
}
