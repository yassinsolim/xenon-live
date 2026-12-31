"use strict";

// Every page works without this script.

const online = document.getElementById("online");
if (online) {
  setInterval(async () => {
    if (document.hidden) return;
    try {
      const answer = await fetch("health");
      if (answer.ok) online.textContent = (await answer.json()).online;
    } catch {
      // The next one may do better.
    }
  }, 15000);
}

const code = document.getElementById("friend-code");
if (code && navigator.clipboard) {
  const copy = document.createElement("button");
  copy.className = "quiet";
  copy.textContent = "Copy";
  copy.addEventListener("click", async () => {
    await navigator.clipboard.writeText(code.textContent);
    copy.textContent = "Copied";
    setTimeout(() => { copy.textContent = "Copy"; }, 1500);
  });
  code.after(" ", copy);
}
