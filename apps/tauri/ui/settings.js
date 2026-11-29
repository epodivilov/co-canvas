const { invoke } = window.__TAURI__.core;
const error = document.querySelector("#error");
const mode = document.querySelector("#mode");
const descriptions = {
  on_demand: "The service stops 60 seconds after the last client disconnects.",
  app_only:
    "The service runs while the app is connected. Closing the window hides it to the menu bar.",
  always: "The service stays available and starts at login when installed.",
};
const names = {
  claude_desktop: "Claude Desktop",
  claude_code: "Claude Code",
  cursor: "Cursor",
  codex: "Codex",
};

function showError(value) {
  error.textContent = String(value);
  error.hidden = false;
}

async function refreshStatus() {
  const status = await invoke("availability_status");
  mode.value = status.mode;
  document.querySelector("#mode-description").textContent = descriptions[status.mode] ?? "";
  document.querySelector("#availability").textContent = status.available
    ? "Service is running."
    : "Service is unavailable.";
  document.querySelector("#startup").textContent = status.installed
    ? `Login startup: ${status.login_startup_configured ? "enabled" : "disabled"}`
    : "Login startup is available in the installed app.";
}

function renderClients(clients) {
  const container = document.querySelector("#clients");
  container.replaceChildren();
  for (const client of clients) {
    const row = document.createElement("div");
    row.className = "client";
    const header = document.createElement("header");
    const title = document.createElement("strong");
    title.textContent = names[client.kind];
    const button = document.createElement("button");
    button.textContent = "Install configuration";
    button.addEventListener("click", async () => {
      button.disabled = true;
      try {
        renderClients(await invoke("install_mcp_client", { kind: client.kind }));
      } catch (cause) {
        showError(cause);
        button.disabled = false;
      }
    });
    header.append(title, button);
    const status = document.createElement("p");
    status.textContent = client.instructions;
    const path = document.createElement("p");
    path.textContent = client.config_path;
    const snippet = document.createElement("pre");
    snippet.textContent = client.config_snippet;
    row.append(header, status, path, snippet);
    container.append(row);
  }
}

mode.addEventListener("change", async () => {
  mode.disabled = true;
  try {
    await invoke("set_availability", { mode: mode.value });
    await refreshStatus();
  } catch (cause) {
    showError(cause);
    await refreshStatus().catch(showError);
  } finally {
    mode.disabled = false;
  }
});

try {
  await refreshStatus();
  renderClients(await invoke("mcp_client_configs"));
} catch (cause) {
  showError(cause);
}
