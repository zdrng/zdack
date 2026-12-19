// zdack for OpenCode: a thin adapter around `zdack hook`, the hooks every agent shares.
//
// It lives inside the zdack checkout and finds the rules, the skills and the template relative
// to itself. The `zdack` command must be on the PATH, at the version in zdack.json; this plugin
// never installs it. Install: see README.md ("Install").
//
// One file for both plugin APIs: OpenCode 2.x loads the default export's `id` and `setup`,
// OpenCode 1.x its `server` (the same as the named export `ZdackPlugin`).
//
// What it does, in a repository that contains a zdack.toml:
//   system prompt   the zdack rules plus where the skills and the template are
//   /zdack-<step>   one command per skill in zdack.json (spec, feature, verify, gaps, incident, new, review, upgrade)
//   before a tool   spec.rs and the rule files change only after the user replied `zdack approve`
//   after a tool    clippy on the touched crate; failures are appended to the tool output
//   end of a turn   scripts/verify.sh --quick; while red the agent is told to continue (max 3 times)
//
// When zdack is missing, is another version or fails, every hook says so: a tool call is
// refused with the reason, the other hooks tell the user and, where they can, the model (the tool
// output, the system prompt). In 1.x the user sees a toast; 2.x has none for server plugins, so
// the system prompt asks the model to pass the message on. Nothing fails silently. Outside a
// zdack project this plugin does nothing, also without zdack; the shell-based adapters refuse
// watched tools everywhere.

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

/** The /zdack-<step> commands; the prompt is `text` followed by the user's input. */
const COMMANDS = Object.entries(META.commands).map(([name, description]) => ({
  name: `zdack-${name}`,
  description: `zdack: ${description}`,
  text:
    `Read ${path.join(ZDACK, "skills", name, "SKILL.md")} and follow it exactly. ` +
    `Where it mentions $ARGUMENTS, use the user input below. ` +
    `zdack is installed at ${ZDACK}; the template is ${path.join(ZDACK, "template")}.\n\n` +
    `User input: `,
}))

/**
 * The hooks, whichever plugin API calls them.
 * @param {string} directory
 * @param {(sessionID: string) => Promise<string | undefined>} parent the parent session's ID, "" for none, undefined when the session cannot be looked up
 * @param {(sessionID: string | undefined, message: string, variant: "error" | "warning") => unknown} warn tells the user
 */
function hooks(directory, parent, warn) {
  /** @type {string | undefined} */
  let rules
  /** The prompts this plugin sent: never the user's `zdack approve` (they quote verify.sh's output). */
  const sent = new Set()
  const active = () => projectRoot(directory) !== undefined

  return {
    /** @param {string | undefined} sessionID @returns {Promise<string | undefined>} the system prompt's addition */
    async system(sessionID) {
      if (!active()) return undefined
      if (rules === undefined) {
        const result = await engine("session-start", { cwd: directory })
        if (result.failed) {
          await warn(sessionID, result.failed, "error")
          return `The zdack hooks cannot run, so spec.rs and the rule files are not protected: ${result.failed}. Tell the user.`
        }
        rules = result.context
      }
      return rules ? `${rules}\n\n${guide()}` : undefined
    },

    /** @param {string} sessionID @param {string} text */
    async prompt(sessionID, text) {
      if (!active() || sent.delete(text)) return
      // A subagent's prompt is written by the agent, never by the user: it never approves.
      const parentID = await parent(sessionID)
      if (parentID === undefined) return warn(sessionID, "zdack could not look up this session: a `zdack approve` in it does not count", "error")
      if (parentID) return
      const result = await engine("prompt", { cwd: directory, session_id: sessionID, prompt: text })
      if (result.failed) await warn(sessionID, result.failed, "error")
    },

    /** Throws (refusing the call) unless the engine allows it. */
    async before(sessionID, tool, input) {
      if (!active()) return
      const result = await engine("pre-tool", { cwd: directory, session_id: sessionID, tool_name: tool, tool_input: input })
      if (result.failed) throw new Error(result.failed) // fail closed: no check, no tool call
      if (result.decision === "deny") throw new Error(result.reason)
    },

    /** @returns {Promise<string | undefined>} text to append to the tool's output */
    async after(sessionID, tool, input) {
      if (!active()) return undefined
      const result = await engine("post-tool", { cwd: directory, session_id: sessionID, tool_name: tool, tool_input: input })
      return result.failed ?? result.feedback
    },

    /** @param {string} sessionID @returns {Promise<string | undefined>} the message that continues the turn */
    async stop(sessionID) {
      if (!active()) return undefined
      if (await parent(sessionID)) return undefined // subagents finish into their parent's turn
      const result = await engine("stop", { cwd: directory, session_id: sessionID })
      if (result.failed) await warn(sessionID, result.failed, "error")
      else if (result.message) await warn(sessionID, result.message, "warning")
      if (!result.continue) return undefined
      sent.add(result.continue)
      return result.continue
    },
  }
}

/** OpenCode 1.x. @type {import("@opencode-ai/plugin").Plugin} */
export const ZdackPlugin = async ({ client, directory }) => {
  const parent = (id) =>
    client.session.get({ path: { id } }).then(
      (session) => (session?.data ? (session.data.parentID ?? "") : undefined),
      () => undefined,
    )
  const warn = (_sessionID, message, variant) => client.tui.showToast({ body: { message, variant } }).catch(() => {})
  const zdack = hooks(directory, parent, warn)
  const running = new Set()

  return {
    config: async (config) => {
      config.command ??= {}
      for (const { name, description, text } of COMMANDS) config.command[name] = { description, template: `${text}$ARGUMENTS` }
    },

    "experimental.chat.system.transform": async (input, output) => {
      const text = await zdack.system(input?.sessionID)
      if (text) output.system.push(text)
    },

    "chat.message": (input, output) =>
      zdack.prompt(input.sessionID, output.parts.map((part) => (part.type === "text" ? part.text : "")).join("\n")),

    "tool.execute.before": (input, output) => zdack.before(input.sessionID, input.tool, output.args),

    "tool.execute.after": async (input, output) => {
      const feedback = await zdack.after(input.sessionID, input.tool, input.args)
      if (feedback) output.output = `${output.output}\n\n${feedback}`
    },

    event: async ({ event }) => {
      if (event.type !== "session.idle") return
      const id = event.properties.sessionID
      if (running.has(id)) return
      running.add(id)
      try {
        const text = await zdack.stop(id)
        // Not awaited: the prompt resolves only when the agent's next turn ends.
        if (text) client.session.prompt({ path: { id }, body: { parts: [{ type: "text", text }] } }).catch(() => {})
      } finally {
        running.delete(id)
      }
    },
  }
}

/** A tool result's content with `text` appended (OpenCode 2.x sends `output` when `content` is empty). */
function appended(result, text) {
  const content =
    typeof result.content === "string"
      ? [{ type: "text", text: result.content }]
      : result.content?.length
        ? result.content
        : [{ type: "text", text: typeof result.output === "string" ? result.output : (JSON.stringify(result.output) ?? "") }]
  return { ...result, content: [...content, { type: "text", text }] }
}

/** OpenCode 2.x. */
async function setup(ctx) {
  const parent = (sessionID) =>
    ctx.session.get({ sessionID }).then(
      (session) => session?.parentID ?? "",
      () => undefined,
    )
  // A server plugin has no toast, and input added to a session continues its turn (added when it is
  // idle, it holds up `opencode run`). So the model's next request in that session carries the
  // message, and the model passes it on: in this turn, or for the stop gate in the next one.
  /** @type {Map<string, Set<string>>} */
  const notes = new Map()
  const warn = (sessionID, message) => {
    if (sessionID) notes.set(sessionID, (notes.get(sessionID) ?? new Set()).add(message))
  }
  const zdack = hooks(ctx.location.directory, parent, warn)

  await ctx.command.transform((editor) => {
    for (const { name, description, text } of COMMANDS) {
      editor.add({
        name,
        description,
        execute: ({ sessionID, prompt, delivery }) => ctx.session.prompt({ ...prompt, sessionID, delivery, text: text + prompt.text }),
      })
    }
  })

  await ctx.session.hook("context", async (event) => {
    const text = await zdack.system(event.sessionID)
    if (text) event.system.push({ type: "text", text })
    const told = [...(notes.get(event.sessionID) ?? [])].filter((note) => !text?.includes(note))
    notes.delete(event.sessionID)
    if (told.length) event.system.push({ type: "text", text: `Tell the user what zdack reported:\n${told.join("\n")}` })
  })

  // Synthetic messages (the stop gate's below) never reach this hook.
  await ctx.session.hook("prompt", (event) => zdack.prompt(event.sessionID, event.prompt.text))

  // Also each tool a Code Mode `execute` program calls: OpenCode runs this hook for every one.
  await ctx.tool.hook("execute.before", (event) => zdack.before(event.sessionID, event.tool, event.input))

  await ctx.tool.hook("execute.after", async (event) => {
    if (event.status !== "completed") return
    const feedback = await zdack.after(event.sessionID, event.tool, event.input)
    if (feedback) event.result = appended(event.result, `\n\n${feedback}`)
  })

  // Runs when the session would go idle; a synthetic message continues it in the same execution.
  await ctx.session.hook("experimental.idle", async ({ sessionID }) => {
    const text = await zdack.stop(sessionID)
    if (text) await ctx.session.synthetic({ sessionID, text }).catch((e) => warn(sessionID, `the stop gate could not continue the turn: ${e?.message ?? e}`))
  })
}

export default { id: "zdack", setup, server: ZdackPlugin }
