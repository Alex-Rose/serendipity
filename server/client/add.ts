import "../../web/src/fonts.ts";
import "../../web/src/style.css";
import "./app.css";
import { api } from "./api.ts";

const form = document.getElementById("add-form") as HTMLFormElement;
const input = document.getElementById("add-url") as HTMLInputElement;
const submit = document.getElementById("add-submit") as HTMLButtonElement;
const status = document.getElementById("status")!;
const added = document.getElementById("added") as HTMLUListElement;

// The page's address is /add/<token>; the token is what lets it add links.
const token = location.pathname.split("/")[2] ?? "";

function setStatus(message: string, tone: "info" | "error" = "info") {
  status.textContent = message;
  status.classList.toggle("is-error", tone === "error");
}

// /add/<token>?url=… fills the link in (from a bookmarklet, say). It's never
// saved without a click, so a link someone sends can't add to your page.
const prefill = new URLSearchParams(location.search).get("url");
if (prefill) input.value = prefill;

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  let url = input.value.trim();
  if (!url) return;
  // People paste "example.com/thing" without the scheme; assume https.
  if (!/^[a-z][a-z0-9+.-]*:/i.test(url)) url = `https://${url}`;
  try {
    new URL(url);
  } catch {
    setStatus("That doesn't look like a web address.", "error");
    return;
  }

  submit.disabled = true;
  setStatus("Saving…");
  try {
    const result = await api<{ url: string; queued: boolean }>(`/add/${encodeURIComponent(token)}`, {
      method: "POST",
      body: { url },
    });
    input.value = "";
    const item = document.createElement("li");
    item.textContent = result.url; // textContent only: never markup.
    added.prepend(item);
    setStatus(result.queued ? "Saved. Its preview will be ready in a moment." : "Saved to your page.");
    // Don't leave a prefilled ?url= behind to be saved twice on reload.
    if (location.search) history.replaceState(null, "", location.pathname);
  } catch (err) {
    setStatus((err as Error).message, "error");
  } finally {
    submit.disabled = false;
    input.focus();
  }
});

input.focus();
