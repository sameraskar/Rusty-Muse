(function () {
  "use strict";

  function invoke(cmd, args) {
    if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === "function") {
      return window.__TAURI_INTERNALS__.invoke(cmd, args || {});
    }
    return Promise.reject(new Error("Tauri IPC is unavailable."));
  }

  const POLL_MS = 1000;
  const READY_PHASES = ["ready", "ready_dns_warning"];
  const HANDOFF_GUIDANCE = "Paste this link to Mira. Token unchanged, do not paste token.";

  const startBtn = document.getElementById("btn-start");
  const optionsBtn = document.getElementById("btn-options");
  const laterBtn = document.getElementById("btn-later");
  const statusEl = document.getElementById("status");
  const messageEl = document.getElementById("message");
  const resultEl = document.getElementById("result");
  const urlField = document.getElementById("connector-url");
  const copyUrlBtn = document.getElementById("btn-copy-url");
  const autoCopyEl = document.getElementById("auto-copy-status");

  let pollTimer = null;

  function setStatus(text, isError) {
    statusEl.textContent = text;
    statusEl.classList.toggle("error", Boolean(isError));
  }

  function respond(choice) {
    stopPolling();
    invoke("reconnect_respond", { choice: choice }).catch(function () {
      window.close();
    });
  }

  function stopPolling() {
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  }

  // Copies ONLY the Connector URL. The persistent bearer token is never present
  // on this page and is never copied here.
  function copyUrlOnly(url) {
    if (!url) {
      return;
    }
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(url).then(
        function () {
          setStatus("Connector URL copied. " + HANDOFF_GUIDANCE, false);
        },
        function () {
          setStatus("Could not copy the Connector URL. Select the link and press Ctrl+C.", true);
        }
      );
    } else {
      setStatus("Select the Connector URL above and press Ctrl+C.", false);
    }
  }

  copyUrlBtn.addEventListener("click", function () {
    urlField.select();
    copyUrlOnly(urlField.value);
  });

  function phaseText(state) {
    const detail = state.detail ? ": " + state.detail : "";
    switch (state.phase) {
      case "downloading":
        return "Downloading the tunnel tool" + detail;
      case "verifying":
        return "Verifying the tunnel tool" + detail;
      case "starting":
        return "Starting the tunnel" + detail;
      case "waiting_dns":
        return "Waiting for DNS propagation" + detail;
      case "health_checking":
        return "Checking the new tunnel" + detail;
      case "ready":
        return state.auto_copied
          ? "Tunnel ready and URL copied to clipboard. " + HANDOFF_GUIDANCE
          : "Tunnel ready. " + HANDOFF_GUIDANCE;
      case "ready_dns_warning":
        return "Tunnel running (local DNS lag). " + HANDOFF_GUIDANCE;
      case "error":
        return "The tunnel could not start" + detail;
      default:
        return (state.phase || "Working") + detail;
    }
  }

  function showResult(state) {
    urlField.value = state.connector_url || "";
    if (state.auto_copied) {
      autoCopyEl.textContent = "Copied Connector URL to clipboard automatically (URL only).";
      autoCopyEl.hidden = false;
    } else {
      autoCopyEl.textContent = "";
      autoCopyEl.hidden = true;
    }
    resultEl.hidden = false;
  }

  function poll() {
    invoke("reconnect_get_state")
      .then(function (state) {
        if (state.version) {
          messageEl.textContent =
            "Rusty Muse updated to version " +
            state.version +
            " and restarted the built-in quick tunnel automatically. " +
            HANDOFF_GUIDANCE;
        } else {
          messageEl.textContent =
            "Rusty Muse restarted the built-in quick tunnel with a new link. " +
            HANDOFF_GUIDANCE;
        }
        const ready = READY_PHASES.indexOf(state.phase) !== -1;
        setStatus(phaseText(state), state.phase === "error");
        if (ready && state.connector_url) {
          stopPolling();
          startBtn.hidden = true;
          showResult(state);
          laterBtn.textContent = "Close";
          copyUrlBtn.focus();
        } else if (state.phase === "error" || state.phase === "disabled") {
          stopPolling();
          startBtn.hidden = false;
          startBtn.disabled = false;
          startBtn.textContent = "Retry tunnel";
        } else {
          startBtn.hidden = true;
        }
      })
      .catch(function (err) {
        stopPolling();
        setStatus("Could not read the tunnel state: " + err, true);
        startBtn.hidden = false;
        startBtn.disabled = false;
      });
  }

  startBtn.addEventListener("click", function () {
    startBtn.disabled = true;
    resultEl.hidden = true;
    setStatus("Starting the tunnel...", false);
    invoke("reconnect_start")
      .then(function () {
        stopPolling();
        pollTimer = setInterval(poll, POLL_MS);
        poll();
      })
      .catch(function (err) {
        setStatus("The tunnel could not start: " + err, true);
        startBtn.hidden = false;
        startBtn.disabled = false;
      });
  });
  optionsBtn.addEventListener("click", function () {
    respond("options");
  });
  laterBtn.addEventListener("click", function () {
    respond("later");
  });

  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape") {
      respond("later");
    }
  });

  pollTimer = setInterval(poll, POLL_MS);
  poll();
  laterBtn.focus();
})();
