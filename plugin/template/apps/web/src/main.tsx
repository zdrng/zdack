import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import init from "./bridge/zdack_app.js";
import { startCore } from "./core";
import "./style.css";

await init();

// Demo session, as in the Android sample. A real app logs in and keeps the session in an
// HttpOnly cookie, out of reach of script (references/shell-web.md, "Hardening").
const core = startCore({ baseUrl: "", token: "alice-token" });

const root = document.getElementById("root");
if (root === null) throw new Error("index.html has no #root");
createRoot(root).render(
  <StrictMode>
    <App core={core} />
  </StrictMode>,
);
