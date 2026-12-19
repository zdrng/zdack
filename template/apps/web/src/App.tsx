/**
 * Draws the `Screen` from the Rust core. Every decision ("is the button enabled?",
 * "show an error?") was already made by the core; this file only renders it.
 */
import { type ReactElement, type SubmitEvent, useSyncExternalStore } from "react";
import type { Failure, TitleProblem, TodoRow } from "./bridge/zdack_app.js";
import type { Core } from "./core";

export function App({ core }: { readonly core: Core }): ReactElement {
  const screen = useSyncExternalStore(core.subscribe, core.screen);

  const submit = (event: SubmitEvent<HTMLFormElement>): void => {
    event.preventDefault();
    // A fresh key per press: the server tells a retry of this press from a new one.
    core.send({ type: "SubmitPressed", idempotencyKey: crypto.randomUUID() });
  };

  return (
    <main>
      <h1>Todos</h1>
      {screen.banner !== undefined && (
        <p role="alert" className="banner">
          {bannerText(screen.banner)}{" "}
          <button type="button" onClick={() => { core.send({ type: "RefreshPressed" }); }}>
            Retry
          </button>
        </p>
      )}
      <form onSubmit={submit}>
        <input
          aria-label="New todo"
          value={screen.draft}
          aria-invalid={screen.draftError !== undefined}
          aria-describedby="draft-error"
          onChange={(e) => { core.send({ type: "DraftChanged", text: e.target.value }); }}
        />
        <button type="submit" disabled={!screen.canSubmit}>
          Add
        </button>
        <p id="draft-error" className="draft-error">
          {screen.draftError !== undefined && draftErrorText(screen.draftError)}
        </p>
      </form>
      {screen.loading && <p role="status">Loading…</p>}
      <ul>
        {screen.items.map((row) => (
          <Row key={row.id} row={row} core={core} />
        ))}
      </ul>
    </main>
  );
}

function Row({ row, core }: { readonly row: TodoRow; readonly core: Core }): ReactElement {
  // Ticking reports a completion, unticking a reopen; the core decides whether either does anything.
  const toggle = (): void => {
    const idempotencyKey = crypto.randomUUID();
    core.send(
      row.done
        ? { type: "ReopenPressed", id: row.id, idempotencyKey }
        : { type: "CompletePressed", id: row.id, idempotencyKey },
    );
  };
  return (
    <li>
      <label>
        <input type="checkbox" checked={row.done} disabled={row.changing} onChange={toggle} />
        {row.title}
      </label>
    </li>
  );
}

// Exhaustive switches without `default`: a new variant in Rust is a type error here.
function bannerText(failure: Failure): string {
  switch (failure) {
    case "Network":
      return "No connection.";
    case "Unauthorized":
      return "Please log in again.";
    case "NotFound":
      return "That todo no longer exists.";
    case "Rejected":
      return "The server rejected the input.";
    case "Server":
      return "Something went wrong on the server.";
    case "Protocol":
      return "Unexpected answer from the server.";
  }
}

function draftErrorText(problem: TitleProblem): string {
  switch (problem) {
    case "Empty":
      return "Please enter a title.";
    case "TooLong":
      return "The title is too long.";
  }
}
