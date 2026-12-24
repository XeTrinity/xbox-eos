import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app";
import "./app.css";

// This is a program, not a web page: no menu of the browser's, and no key that
// loads the page anew.
if (import.meta.env.PROD) {
  window.addEventListener("contextmenu", (e) => e.target instanceof HTMLInputElement || e.preventDefault());
  window.addEventListener("keydown", (e) => {
    if (e.key === "F5" || (e.ctrlKey && e.key.toLowerCase() === "r")) e.preventDefault();
  });
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
