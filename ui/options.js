(function () {
  "use strict";

  function invoke(cmd, args) {
    if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === "function") {
      return window.__TAURI_INTERNALS__.invoke(cmd, args || {});
    }
    return Promise.reject(new Error("Tauri IPC is unavailable."));
  }

  const statusEl = document.getElementById("status");
  function setStatus(message, isError) {
    statusEl.textContent = message || "";
    statusEl.style.color = isError ? "#f87171" : "#7cc4ff";
  }

  function renderState(state) {
    document.getElementById("version-badge").textContent = state.version + " (" + state.platform + ")";
    document.getElementById("install-mode").textContent = state.install_mode;
    document.getElementById("update-channel").value = state.update_channel;
    document.getElementById("update-auto").checked = !!state.update_check_enabled;
    document.getElementById("destroy-enabled").checked = !!state.destroy_enabled;
    document.getElementById("hidden-threshold").value = state.hidden_threshold_minutes;
    document.getElementById("start-with-system").checked = !!state.start_with_system;
    document.getElementById("zoom-factor").value = String(state.zoom_factor);
    document.getElementById("download-dialog").checked = !!state.download_complete_dialog;
    document.getElementById("gpu-acceleration").checked = !!state.gpu_acceleration;
    document.getElementById("mcp-port").value = state.mcp_port;
    document.getElementById("mcp-endpoint").textContent = state.mcp_endpoint;
    document.getElementById("mcp-status").textContent = state.mcp_running
      ? "Listening on 127.0.0.1"
      : "Stopped (zero listeners)";

    const tokenRow = document.getElementById("token-row");
    const tokenInput = document.getElementById("mcp-token");
    if (state.mcp_running && state.mcp_token) {
      tokenRow.style.display = "flex";
      tokenInput.value = state.mcp_token;
    } else {
      tokenRow.style.display = "none";
      tokenInput.value = "";
    }

    document.getElementById("file-access-level").value = state.file_access_level;
    document.getElementById("computer-use-level").value = state.computer_use_level;
    document.getElementById("allowed-apps").value = (state.allowed_apps || []).join("\n");

    const list = document.getElementById("folder-list");
    list.innerHTML = "";
    (state.allowed_folders || []).forEach(function (folder) {
      const li = document.createElement("li");
      const span = document.createElement("span");
      span.textContent = folder;
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "secondary";
      btn.textContent = "Remove";
      btn.addEventListener("click", function () {
        invoke("options_remove_folder", { folder: folder })
          .then(function (next) {
            renderState(next);
            setStatus("Folder removed.");
            return loadAudit();
          })
          .catch(function (err) {
            setStatus(String(err), true);
          });
      });
      li.appendChild(span);
      li.appendChild(btn);
      list.appendChild(li);
    });
  }

  function loadState() {
    return invoke("options_get_state")
      .then(renderState)
      .catch(function (err) {
        setStatus("Could not load options: " + err, true);
      });
  }

  function loadAudit() {
    return invoke("options_get_audit", { limit: 100 })
      .then(function (lines) {
        const el = document.getElementById("audit-log");
        el.textContent = lines && lines.length ? lines.join("\n") : "No audit entries yet.";
      })
      .catch(function (err) {
        setStatus("Could not load audit log: " + err, true);
      });
  }

  function updateSetting(key, value, message) {
    invoke("options_set_setting", { key: key, value: value })
      .then(function (next) {
        renderState(next);
        setStatus(message || "Saved.");
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
        loadState();
      });
  }

  document.getElementById("update-channel").addEventListener("change", function (e) {
    updateSetting("update_channel", e.target.value, "Update channel saved.");
  });
  document.getElementById("update-auto").addEventListener("change", function (e) {
    updateSetting("update_check_enabled", e.target.checked, "Automatic update setting saved.");
  });
  document.getElementById("check-updates").addEventListener("click", function () {
    invoke("options_run_action", { action: "check_updates" })
      .then(function (msg) {
        setStatus(msg);
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
  });

  document.getElementById("destroy-enabled").addEventListener("change", function (e) {
    updateSetting("destroy_enabled", e.target.checked, "Enable destroy updated.");
  });
  document.getElementById("hidden-threshold").addEventListener("change", function (e) {
    const minutes = parseInt(e.target.value, 10);
    if (!Number.isFinite(minutes)) return;
    updateSetting("hidden_threshold_minutes", minutes, "Hidden threshold updated.");
  });
  document.getElementById("start-with-system").addEventListener("change", function (e) {
    updateSetting("start_with_system", e.target.checked, "Autostart setting updated.");
  });
  document.getElementById("zoom-factor").addEventListener("change", function (e) {
    updateSetting("zoom_factor", parseFloat(e.target.value), "Zoom updated.");
  });
  document.getElementById("zoom-reset").addEventListener("click", function () {
    updateSetting("zoom_factor", 1.0, "Zoom reset to 100%.");
  });
  document.getElementById("download-dialog").addEventListener("change", function (e) {
    updateSetting("download_complete_dialog", e.target.checked, "Download dialog setting updated.");
  });
  document.getElementById("gpu-acceleration").addEventListener("change", function (e) {
    updateSetting(
      "gpu_acceleration",
      e.target.checked,
      "GPU setting saved. Restart Rusty Muse to apply."
    );
  });

  document.getElementById("open-downloads").addEventListener("click", function () {
    invoke("options_run_action", { action: "open_downloads" }).catch(function (err) {
      setStatus(String(err), true);
    });
  });
  document.getElementById("open-config").addEventListener("click", function () {
    invoke("options_run_action", { action: "open_config" }).catch(function (err) {
      setStatus(String(err), true);
    });
  });
  document.getElementById("save-log").addEventListener("click", function () {
    invoke("options_run_action", { action: "save_log" })
      .then(function (msg) {
        setStatus(msg);
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
  });

  document.getElementById("file-access-level").addEventListener("change", function (e) {
    updateSetting("file_access_level", e.target.value, "File access level updated.");
  });
  document.getElementById("mcp-port").addEventListener("change", function (e) {
    const port = parseInt(e.target.value, 10);
    if (!Number.isFinite(port)) return;
    updateSetting("mcp_port", port, "MCP port updated.");
  });
  document.getElementById("add-folder").addEventListener("click", function () {
    invoke("options_pick_folder")
      .then(function (next) {
        renderState(next);
        setStatus("Folder added.");
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
  });
  document.getElementById("copy-token").addEventListener("click", function () {
    const input = document.getElementById("mcp-token");
    input.select();
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(input.value).then(
        function () {
          setStatus("Bearer token copied.");
        },
        function () {
          setStatus("Select and copy the token manually.", true);
        }
      );
    } else {
      setStatus("Select and copy the token manually.");
    }
  });

  document.getElementById("computer-use-level").addEventListener("change", function (e) {
    updateSetting("computer_use_level", e.target.value, "Computer use level updated.");
  });
  document.getElementById("save-allowed-apps").addEventListener("click", function () {
    const apps = document
      .getElementById("allowed-apps")
      .value.split(/\r?\n/)
      .map(function (s) {
        return s.trim();
      })
      .filter(Boolean);
    invoke("options_set_allowed_apps", { apps: apps })
      .then(function (next) {
        renderState(next);
        setStatus("App allowlist saved.");
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
  });

  document.getElementById("kill-switch").addEventListener("click", function () {
    invoke("options_kill_switch")
      .then(function (next) {
        renderState(next);
        setStatus("Kill switch activated: file access and computer use disabled.");
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
  });
  document.getElementById("refresh-audit").addEventListener("click", loadAudit);

  window.__rustyOptionsRefresh = function () {
    loadState();
    loadAudit();
  };

  loadState();
  loadAudit();
})();
