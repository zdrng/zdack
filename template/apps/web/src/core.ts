/**
 * The only "logic" in TypeScript: forward events to the Rust core, publish the screen it
 * returns, execute the effects it asks for. No business rule lives here.
 */
import { type HttpEffect, type Screen, type UiEvent, WebApp } from "./bridge/zdack_app.js";
import { type Api, execute } from "./effects";

/** The running core, as React reads it (`useSyncExternalStore`). */
export interface Core {
  /** Draw exactly this. */
  readonly screen: () => Screen;
  readonly subscribe: (listener: () => void) => () => void;
  /** Report what the user did. */
  readonly send: (event: UiEvent) => void;
}

/** Starts the core: one per page, before the first render. */
export function startCore(api: Api): Core {
  const app = new WebApp();
  let screen = app.screen();
  const listeners = new Set<() => void>();

  const send = (event: UiEvent): void => {
    // `dispatch` throws only for a shell bug (an event the bridge's types rule out).
    const update = app.dispatch(event);
    screen = update.screen;
    for (const listener of listeners) listener();
    for (const effect of update.effects) run(effect);
  };

  // Every answer goes back, late or out of order ones too: whether one is stale is the core's
  // decision (references/bridge.md).
  const run = (effect: HttpEffect): void => {
    void execute(api, effect.call).then((result) => {
      send({ type: "HttpDone", requestId: effect.requestId, result });
    });
  };

  send({ type: "Started" });
  return {
    screen: () => screen,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    send,
  };
}
