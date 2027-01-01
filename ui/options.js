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
    statusEl.style.color = isError ? "var(--danger-text, #f87171)" : "var(--accent-text, #f29d72)";
  }

  // Token fields stay masked. Show reveals one for 30 seconds or until the
  // window loses focus, whichever comes first. Copy never unmasks.
  const REVEAL_MS = 30000;
  const activeReveals = new Set();
  function hideAllReveals() {
    Array.from(activeReveals).forEach(function (hide) {
      hide();
    });
  }
  function bindReveal(input, button) {
    let timer = null;
    function hide() {
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
      input.type = "password";
      button.textContent = "Show";
      button.setAttribute("aria-pressed", "false");
      activeReveals.delete(hide);
    }
    button.setAttribute("aria-pressed", "false");
    button.addEventListener("click", function () {
      if (input.type === "text") {
        hide();
        return;
      }
      input.type = "text";
      button.textContent = "Hide";
      button.setAttribute("aria-pressed", "true");
      timer = setTimeout(hide, REVEAL_MS);
      activeReveals.add(hide);
    });
  }
  window.addEventListener("blur", hideAllReveals);

  // Tracks editable inputs with unsaved user edits so 1s tunnel polls or Rust
  // notify_changed refreshes never clobber a field after the user moves focus
  // to another control (for example from Public hostname to Tunnel token).
  const dirtyFields = new Set();
  function trackDirty(id) {
    const el = document.getElementById(id);
    if (!el) return;
    el.addEventListener("input", function () {
      dirtyFields.add(id);
    });
  }
  function clearDirty(id) {
    dirtyFields.delete(id);
  }
  function syncEditableValue(id, serverValue) {
    const el = document.getElementById(id);
    if (!el) return;
    const next = serverValue == null ? "" : String(serverValue);
    if (document.activeElement === el || dirtyFields.has(id)) {
      return;
    }
    if (el.value !== next) {
      el.value = next;
    }
  }
  [
    "cloud-invite-code",
    "stable-hostname",
    "allowed-apps",
    "denied-apps",
    "hidden-threshold",
    "mcp-port",
    "file-max-file-mb",
    "file-max-chunk-mb",
  ].forEach(trackDirty);

  let lastFoldersKey = null;
  let lastTrustedChatsKey = null;
  let lastStableEndpoint = null;
  let lastCloudProvisioned = false;

  function renderState(state) {
    document.getElementById("version-badge").textContent = state.version + " (" + state.platform + ")";
    document.getElementById("install-mode").textContent = state.install_mode;
    document.getElementById("update-channel").value = state.update_channel;
    document.getElementById("update-auto").checked = !!state.update_check_enabled;
    document.getElementById("destroy-enabled").checked = !!state.destroy_enabled;
    syncEditableValue("hidden-threshold", state.hidden_threshold_minutes);
    document.getElementById("start-with-system").checked = !!state.start_with_system;
    document.getElementById("zoom-factor").value = String(state.zoom_factor);
    document.getElementById("download-dialog").checked = !!state.download_complete_dialog;
    document.getElementById("icon-animation").checked = state.icon_animation_enabled !== false;
    const reducedEl = document.getElementById("reduced-motion-note");
    if (reducedEl) {
      reducedEl.style.display = state.reduced_motion_active ? "block" : "none";
    }
    document.getElementById("gpu-acceleration").checked = !!state.gpu_acceleration;
    const linuxSafeGroup = document.getElementById("linux-safe-mode-group");
    if (linuxSafeGroup) {
      const isLinux = state.platform === "linux";
      linuxSafeGroup.style.display = isLinux ? "block" : "none";
      const safeInput = document.getElementById("linux-safe-mode");
      if (safeInput) {
        safeInput.checked = !!state.linux_safe_mode;
      }
      const renderSummary = document.getElementById("linux-render-summary");
      if (renderSummary) {
        renderSummary.textContent = isLinux && state.linux_render_summary
          ? "Current Linux renderer: " + state.linux_render_summary
          : "";
      }
    }
    const portInput = document.getElementById("mcp-port");
    const portLockNote = document.getElementById("mcp-port-lock-note");
    const portLocked = Boolean(state.tunnel_provisioned && state.stable_endpoint);
    if (portInput) {
      portInput.disabled = portLocked;
    }
    if (portLockNote) {
      portLockNote.style.display = portLocked ? "block" : "none";
    }
    syncEditableValue("mcp-port", state.mcp_port);
    document.getElementById("mcp-endpoint").textContent = state.mcp_endpoint;
    document.getElementById("mcp-status").textContent = state.mcp_running
      ? "Listening on 127.0.0.1"
      : "Stopped";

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
    document.getElementById("file-approval-default").value = state.file_approval_default || "allow";
    document.getElementById("file-show-dotfiles").checked = state.file_show_dotfiles !== false;
    document.getElementById("file-follow-symlinks").checked = state.file_follow_symlinks !== false;
    document.getElementById("file-chunked-transfer").checked = state.file_chunked_transfer !== false;
    syncEditableValue("file-max-file-mb", state.file_max_file_mb || 25);
    syncEditableValue("file-max-chunk-mb", state.file_max_chunk_mb || 5);
    document.getElementById("computer-use-level").value = state.computer_use_level;
    document.getElementById("computer-elevated-policy").value = state.computer_elevated_policy || "ask";
    document.getElementById("computer-trusted-expiry").value = state.computer_trusted_expiry || "30m";
    syncEditableValue("allowed-apps", (state.allowed_apps || []).join("\n"));
    syncEditableValue("denied-apps", (state.computer_denied_apps || []).join("\n"));

    const cooldownEl = document.getElementById("cooldown-banner");
    const nowSec = Math.floor(Date.now() / 1000);
    if (state.computer_trust_cooldown_until && state.computer_trust_cooldown_until > nowSec) {
      const mins = Math.ceil((state.computer_trust_cooldown_until - nowSec) / 60);
      cooldownEl.style.display = "block";
      cooldownEl.textContent = "Kill switch trust cooldown active (" + mins + " min remaining).";
    } else {
      cooldownEl.style.display = "none";
      cooldownEl.textContent = "";
    }

    document.getElementById("tunnel-auto-copy").checked = !!state.tunnel_auto_copy_url;
    renderTrustedChats(state.trusted_chats || []);
    renderTunnel(state.tunnel, state.mcp_token);
    renderStableEndpoint(state);

    const folders = state.allowed_folders || [];
    const foldersKey = JSON.stringify(folders);
    if (foldersKey !== lastFoldersKey) {
      lastFoldersKey = foldersKey;
      const list = document.getElementById("folder-list");
      list.innerHTML = "";
      folders.forEach(function (folder) {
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

  function updateSetting(key, value, message, fieldId) {
    invoke("options_set_setting", { key: key, value: value })
      .then(function (next) {
        if (fieldId) clearDirty(fieldId);
        renderState(next);
        setStatus(message || "Saved.");
        return loadAudit();
      })
      .catch(function (err) {
        if (fieldId) clearDirty(fieldId);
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
    if (!Number.isFinite(minutes)) {
      clearDirty("hidden-threshold");
      loadState();
      return;
    }
    updateSetting("hidden_threshold_minutes", minutes, "Hidden threshold updated.", "hidden-threshold");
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
  document.getElementById("icon-animation").addEventListener("change", function (e) {
    updateSetting(
      "icon_animation_enabled",
      e.target.checked,
      e.target.checked ? "Icon animation enabled." : "Icon animation disabled (static icon active)."
    );
  });
  document.getElementById("gpu-acceleration").addEventListener("change", function (e) {
    updateSetting(
      "gpu_acceleration",
      e.target.checked,
      "GPU setting saved. Restart Rusty Muse to apply."
    );
  });
  const linuxSafeModeEl = document.getElementById("linux-safe-mode");
  if (linuxSafeModeEl) {
    linuxSafeModeEl.addEventListener("change", function (e) {
      updateSetting(
        "linux_safe_mode",
        e.target.checked,
        "Linux safe mode saved. Restart Rusty Muse to apply."
      );
    });
  }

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
    if (!Number.isFinite(port)) {
      clearDirty("mcp-port");
      loadState();
      return;
    }
    updateSetting("mcp_port", port, "MCP port updated.", "mcp-port");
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
  function renderTrustedChats(sessions) {
    const key = JSON.stringify(sessions);
    if (key === lastTrustedChatsKey) {
      return;
    }
    lastTrustedChatsKey = key;
    const list = document.getElementById("trusted-chat-list");
    while (list.firstChild) {
      list.removeChild(list.firstChild);
    }
    sessions.forEach(function (session) {
      const li = document.createElement("li");
      const meta = document.createElement("span");
      const exp = session.expires_at_epoch
        ? "expires " + new Date(session.expires_at_epoch * 1000).toLocaleTimeString()
        : "forever";
      meta.textContent = session.label + " (" + exp + ")";
      const btns = document.createElement("div");
      btns.className = "actions";
      btns.style.marginTop = "0";
      const tokenField = document.createElement("input");
      tokenField.type = "password";
      tokenField.readOnly = true;
      tokenField.autocomplete = "off";
      tokenField.className = "copy-field";
      tokenField.setAttribute("aria-label", "Capability token for " + session.label);
      tokenField.value = session.token;
      const showBtn = document.createElement("button");
      showBtn.type = "button";
      showBtn.className = "secondary";
      showBtn.textContent = "Show";
      bindReveal(tokenField, showBtn);
      const copyBtn = document.createElement("button");
      copyBtn.type = "button";
      copyBtn.className = "secondary";
      copyBtn.textContent = "Copy token";
      copyBtn.addEventListener("click", function () {
        if (navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(session.token).then(
            function () {
              setStatus("Trusted chat token copied.");
            },
            function () {
              setStatus("Could not copy trusted chat token.", true);
            }
          );
        }
      });
      const revBtn = document.createElement("button");
      revBtn.type = "button";
      revBtn.className = "secondary";
      revBtn.textContent = "Revoke";
      revBtn.addEventListener("click", function () {
        invoke("options_revoke_trusted_chat", { id: session.id })
          .then(function (next) {
            renderState(next);
            setStatus("Trusted chat revoked.");
            return loadAudit();
          })
          .catch(function (err) {
            setStatus(String(err), true);
          });
      });
      btns.appendChild(tokenField);
      btns.appendChild(showBtn);
      btns.appendChild(copyBtn);
      btns.appendChild(revBtn);
      li.appendChild(meta);
      li.appendChild(btns);
      list.appendChild(li);
    });
  }

  let tunnelPollTimer = null;
  const TUNNEL_TRANSITIONAL = {
    downloading: true,
    verifying: true,
    starting: true,
    waiting_dns: true,
    health_checking: true,
  };

  function tunnelLabel(phase) {
    switch (phase) {
      case "downloading": return "Downloading helper";
      case "verifying": return "Checking download";
      case "starting": return "Starting connection";
      case "waiting_dns": return "Waiting for address";
      case "health_checking": return "Checking connection";
      case "ready": return "Ready";
      case "ready_dns_warning": return "Ready (local lookup delay)";
      case "error": return "Error";
      default: return "Off";
    }
  }

  function isTunnelActive(tunnel) {
    return (
      !!tunnel &&
      tunnel.state !== "error" &&
      (tunnel.enabled ||
        TUNNEL_TRANSITIONAL[tunnel.state] ||
        tunnel.state === "ready" ||
        tunnel.state === "ready_dns_warning")
    );
  }

  function formatMb(bytes) {
    return (bytes / (1024 * 1024)).toFixed(1) + " MB";
  }

  function renderTunnel(tunnel, mcpToken) {
    if (!tunnel) return;
    const statusBadge = document.getElementById("tunnel-status");
    statusBadge.textContent = tunnelLabel(tunnel.state);
    document.getElementById("tunnel-version").textContent =
      tunnel.pinned_version + (tunnel.binary_installed ? " (installed)" : " (not downloaded)");

    let detail = tunnel.detail || "";
    if (tunnel.state === "downloading") {
      detail = "Downloading helper " + tunnel.pinned_version + ": " +
        tunnel.download_percent + "% (" + formatMb(tunnel.downloaded_bytes) +
        " / " + formatMb(tunnel.total_bytes) + ")";
    } else if (tunnel.state === "disabled" && !detail) {
      detail = "Off by default. Nothing is downloaded and nothing connects until you choose an option below.";
    }
    document.getElementById("tunnel-detail").textContent = detail;

    const progressWrap = document.getElementById("tunnel-progress-wrap");
    const progressBar = document.getElementById("tunnel-progress-bar");
    if (tunnel.state === "downloading" || tunnel.state === "verifying") {
      progressWrap.style.display = "block";
      progressBar.style.width = tunnel.download_percent + "%";
    } else {
      progressWrap.style.display = "none";
      progressBar.style.width = "0%";
    }

    const toggleBtn = document.getElementById("tunnel-toggle");
    const isActive = isTunnelActive(tunnel);
    toggleBtn.textContent = isActive ? "Turn off connection" : "Turn on connection";
    toggleBtn.dataset.action = isActive ? "disable" : "enable";

    document.getElementById("tunnel-cancel").style.display =
      tunnel.state === "downloading" || tunnel.state === "verifying" ? "inline-block" : "none";
    document.getElementById("tunnel-remove").style.display =
      tunnel.binary_installed ? "inline-block" : "none";

    const autoCopyStatus = document.getElementById("tunnel-autocopy-status");
    if (tunnel.auto_copied && tunnel.url_rotates) {
      autoCopyStatus.style.display = "block";
      autoCopyStatus.textContent = "New quick link copied to clipboard automatically (link only, token unchanged).";
    } else {
      autoCopyStatus.style.display = "none";
      autoCopyStatus.textContent = "";
    }

    // Keep Connector link copyable immediately once parsed (even during lookup wait or warning).
    const readyPanel = document.getElementById("tunnel-ready-panel");
    const handoffNote = document.getElementById("tunnel-handoff-note");
    if (tunnel.connector_url && mcpToken) {
      readyPanel.style.display = "block";
      document.getElementById("tunnel-connector-url").value = tunnel.connector_url;
      document.getElementById("tunnel-bearer-token").value = mcpToken;
      handoffNote.style.display = tunnel.url_rotates ? "block" : "none";
    } else {
      readyPanel.style.display = "none";
      document.getElementById("tunnel-connector-url").value = "";
      document.getElementById("tunnel-bearer-token").value = "";
      handoffNote.style.display = "none";
    }

    if (TUNNEL_TRANSITIONAL[tunnel.state]) {
      if (!tunnelPollTimer) {
        tunnelPollTimer = setInterval(loadState, 1000);
      }
    } else if (tunnelPollTimer) {
      clearInterval(tunnelPollTimer);
      tunnelPollTimer = null;
    }
  }

  const QUICK_URL_ROTATES =
    "This private quick link changes every time Rusty Muse restarts. " +
    "Choose Connect once with the cloud below so you never have to paste a new link again.";

  // The tunnel token is never sent back to this page: the field stays empty
  // and only its placeholder says whether a token is stored.
  function renderStableEndpoint(state) {
    const tunnel = state.tunnel || {};
    const warning = document.getElementById("tunnel-url-rotates");
    const showRotates = Boolean(tunnel.url_rotates) && tunnel.state !== "disabled";
    warning.textContent = showRotates ? QUICK_URL_ROTATES : "";
    warning.style.display = showRotates ? "block" : "none";

    const hasStable = Boolean(state.stable_endpoint);
    const isCloudProvisioned = hasStable && Boolean(state.tunnel_provisioned);
    const isOwnStable = hasStable && !state.tunnel_provisioned;
    const isQuickActive = !hasStable && isTunnelActive(tunnel);
    lastStableEndpoint = state.stable_endpoint || null;
    lastCloudProvisioned = isCloudProvisioned;

    // Users already on a permanent connection (cloud or own) never see the beta
    // access code prompt.
    const cloudGateBox = document.getElementById("cloud-gate-box");
    const cloudConnectedNote = document.getElementById("cloud-connected-note");
    if (hasStable) {
      cloudGateBox.style.display = "none";
      cloudConnectedNote.style.display = "block";
      cloudConnectedNote.textContent = isCloudProvisioned
        ? "Your permanent cloud connection is set up and ready. No access code needed."
        : "You are already using your own permanent connection below. No access code needed.";
    } else {
      cloudGateBox.style.display = "block";
      cloudConnectedNote.style.display = "none";
    }

    document.getElementById("choice-cloud-badge").style.display = isCloudProvisioned ? "inline-block" : "none";
    document.getElementById("choice-quick-badge").style.display = isQuickActive ? "inline-block" : "none";
    document.getElementById("choice-own-badge").style.display = isOwnStable ? "inline-block" : "none";
    document.getElementById("choice-cloud").className =
      "choice-card recommended" + (isCloudProvisioned ? " active" : "");
    document.getElementById("choice-quick").className =
      "choice-card" + (isQuickActive ? " active" : "");
    document.getElementById("choice-own").className =
      "choice-card" + (isOwnStable ? " active" : "");

    document.getElementById("stable-service-url").textContent =
      "http://127.0.0.1:" + state.mcp_port;
    const ownHost = isOwnStable ? state.stable_endpoint : "";
    syncEditableValue("stable-hostname", ownHost);
    const host = ownHost || "<hostname>";
    document.getElementById("stable-connector-url").textContent = "https://" + host + "/mcp";
    document.getElementById("stable-token").placeholder = isOwnStable
      ? "Token stored (leave empty to keep it)"
      : "Paste the tunnel token";
    const clearBtn = document.getElementById("stable-clear");
    const clearNote = document.getElementById("stable-clear-note");
    if (clearBtn) {
      clearBtn.disabled = !isOwnStable;
    }
    if (clearNote) {
      clearNote.style.display = isCloudProvisioned ? "block" : "none";
    }
  }

  function saveStableEndpoint(hostname, token, message, forceClearCloud) {
    const payload = { hostname: hostname, token: token };
    if (forceClearCloud) {
      payload.forceClearCloud = true;
    }
    invoke("options_set_stable_endpoint", payload)
      .then(function (next) {
        clearDirty("stable-hostname");
        document.getElementById("stable-token").value = "";
        renderState(next);
        document.getElementById("stable-status").textContent = message;
        setStatus(message);
        return loadAudit();
      })
      .catch(function (err) {
        document.getElementById("stable-status").textContent = String(err);
        setStatus(String(err), true);
      });
  }

  document.getElementById("cloud-connect").addEventListener("click", function () {
    const codeInput = document.getElementById("cloud-invite-code");
    const connectBtn = document.getElementById("cloud-connect");
    const cloudStatus = document.getElementById("cloud-status");
    const inviteCode = codeInput.value.trim();
    if (!inviteCode) {
      const msg = "That access code was not accepted. Check the code and try again.";
      cloudStatus.textContent = msg;
      setStatus(msg, true);
      return;
    }
    connectBtn.disabled = true;
    cloudStatus.textContent = "Setting up your permanent cloud connection...";
    setStatus("Setting up your permanent cloud connection...");
    invoke("options_provision_cloud_endpoint", { inviteCode: inviteCode })
      .then(function (next) {
        connectBtn.disabled = false;
        codeInput.value = "";
        clearDirty("cloud-invite-code");
        renderState(next);
        const msg = next.mcp_running
          ? "Permanent cloud connection ready. Starting connection now..."
          : "Cloud connection saved. Enable File access (with a folder) or Computer use above, then click Turn on connection.";
        cloudStatus.textContent = msg;
        setStatus(msg);
        return loadAudit();
      })
      .catch(function (err) {
        connectBtn.disabled = false;
        const msg = String(err);
        cloudStatus.textContent = msg;
        setStatus(msg, true);
      });
  });

  document.getElementById("quick-connect").addEventListener("click", function () {
    const startQuick = function () {
      runTunnelAction("enable", "Starting private quick connection...");
    };
    if (lastStableEndpoint) {
      invoke("options_set_stable_endpoint", { hostname: "", token: "", forceClearCloud: true })
        .then(function (next) {
          clearDirty("stable-hostname");
          document.getElementById("stable-hostname").value = "";
          document.getElementById("stable-token").value = "";
          renderState(next);
          if (next.mcp_running && !isTunnelActive(next.tunnel)) {
            startQuick();
          } else {
            setStatus("Switched to private quick connection.");
          }
          return loadAudit();
        })
        .catch(function (err) {
          setStatus(String(err), true);
        });
    } else {
      startQuick();
    }
  });

  document.getElementById("stable-save").addEventListener("click", function () {
    const hostname = document.getElementById("stable-hostname").value.trim();
    const token = document.getElementById("stable-token").value.trim();
    if (!hostname) {
      setStatus("Enter the public hostname of your Cloudflare tunnel.", true);
      return;
    }
    saveStableEndpoint(hostname, token, "Own connection saved.");
  });
  document.getElementById("stable-clear").addEventListener("click", function () {
    if (lastCloudProvisioned) {
      const msg = "Your permanent cloud connection is active above. Use Private quick connection to switch off the cloud.";
      document.getElementById("stable-status").textContent = msg;
      setStatus(msg, true);
      return;
    }
    document.getElementById("stable-hostname").value = "";
    saveStableEndpoint("", "", "Own connection cleared; private quick connection will be used.", false);
  });

  function copyInputValue(inputId, label) {
    const input = document.getElementById(inputId);
    if (input.type !== "password") {
      input.select();
    }
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(input.value).then(
        function () {
          setStatus(label + " copied.");
        },
        function () {
          setStatus("Select and copy the " + label.toLowerCase() + " manually.", true);
        }
      );
    } else {
      setStatus("Select and copy the " + label.toLowerCase() + " manually.");
    }
  }

  function runTunnelAction(action, message) {
    invoke("options_tunnel_action", { action: action })
      .then(function (next) {
        renderState(next);
        setStatus(message);
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
        loadState();
      });
  }

  document.getElementById("tunnel-auto-copy").addEventListener("change", function (e) {
    updateSetting(
      "tunnel_auto_copy_url",
      e.target.checked,
      e.target.checked
        ? "Auto-copy quick link when ready enabled (link only, never token)."
        : "Auto-copy quick link when ready disabled."
    );
  });
  document.getElementById("tunnel-toggle").addEventListener("click", function (e) {
    const action = e.currentTarget.dataset.action || "enable";
    runTunnelAction(
      action,
      action === "enable" ? "Starting connection..." : "Connection turned off."
    );
  });
  document.getElementById("tunnel-cancel").addEventListener("click", function () {
    runTunnelAction("cancel", "Helper download cancelled.");
  });
  document.getElementById("tunnel-remove").addEventListener("click", function () {
    runTunnelAction("remove", "Helper tool removed.");
  });
  document.getElementById("copy-tunnel-url").addEventListener("click", function () {
    copyInputValue("tunnel-connector-url", "Connector link");
  });
  document.getElementById("copy-tunnel-token").addEventListener("click", function () {
    copyInputValue("tunnel-bearer-token", "Access token");
  });

  document.getElementById("copy-token").addEventListener("click", function () {
    copyInputValue("mcp-token", "Access token");
  });
  document.getElementById("rotate-token").addEventListener("click", function () {
    const question =
      "Rotate the access token? The muse.ai connector stops working until you paste the new token into it.";
    if (!window.confirm(question)) return;
    invoke("options_rotate_token")
      .then(function (next) {
        renderState(next);
        setStatus("Access token rotated. Paste the new token into the muse.ai connector.");
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
  });
  bindReveal(document.getElementById("mcp-token"), document.getElementById("show-token"));
  bindReveal(
    document.getElementById("tunnel-bearer-token"),
    document.getElementById("show-tunnel-token")
  );

  document.getElementById("file-approval-default").addEventListener("change", function (e) {
    updateSetting("file_approval_default", e.target.value, "Write approval default updated.");
  });
  document.getElementById("file-show-dotfiles").addEventListener("change", function (e) {
    updateSetting("file_show_dotfiles", e.target.checked, "Dotfiles setting updated.");
  });
  document.getElementById("file-follow-symlinks").addEventListener("change", function (e) {
    updateSetting("file_follow_symlinks", e.target.checked, "Symlink policy updated.");
  });
  document.getElementById("file-chunked-transfer").addEventListener("change", function (e) {
    updateSetting("file_chunked_transfer", e.target.checked, "Chunked transfer setting updated.");
  });
  document.getElementById("file-max-file-mb").addEventListener("change", function (e) {
    const mb = parseInt(e.target.value, 10);
    if (!Number.isFinite(mb)) {
      clearDirty("file-max-file-mb");
      loadState();
      return;
    }
    updateSetting("file_max_file_mb", mb, "Max file size updated.", "file-max-file-mb");
  });
  document.getElementById("file-max-chunk-mb").addEventListener("change", function (e) {
    const mb = parseInt(e.target.value, 10);
    if (!Number.isFinite(mb)) {
      clearDirty("file-max-chunk-mb");
      loadState();
      return;
    }
    updateSetting("file-max-chunk-mb", mb, "Max chunk size updated.", "file-max-chunk-mb");
  });

  document.getElementById("computer-use-level").addEventListener("change", function (e) {
    updateSetting("computer_use_level", e.target.value, "Computer use level updated.");
  });
  document.getElementById("computer-trusted-expiry").addEventListener("change", function (e) {
    updateSetting("computer_trusted_expiry", e.target.value, "Trusted chat expiry updated.");
  });
  document.getElementById("computer-elevated-policy").addEventListener("change", function (e) {
    updateSetting("computer_elevated_policy", e.target.value, "Elevated policy updated.");
  });
  document.getElementById("save-denied-apps").addEventListener("click", function () {
    const apps = document
      .getElementById("denied-apps")
      .value.split(/\r?\n/)
      .map(function (s) {
        return s.trim();
      })
      .filter(Boolean);
    invoke("options_set_denied_apps", { apps: apps })
      .then(function (next) {
        clearDirty("denied-apps");
        renderState(next);
        setStatus("User app denylist saved.");
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
  });
  document.getElementById("create-trusted-chat").addEventListener("click", function () {
    const label = document.getElementById("trusted-chat-label").value.trim();
    const expiry = document.getElementById("trusted-chat-expiry").value;
    invoke("options_create_trusted_chat", { label: label, expiry: expiry })
      .then(function (next) {
        document.getElementById("trusted-chat-label").value = "";
        renderState(next);
        setStatus("Trusted chat capability token created.");
        return loadAudit();
      })
      .catch(function (err) {
        setStatus(String(err), true);
      });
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
        clearDirty("allowed-apps");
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
        setStatus("Kill switch prompt opened (press Ctrl+Alt+Shift+K again to bypass confirmation).");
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
