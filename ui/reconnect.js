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
          setStatus("Connection link copied. " + HANDOFF_GUIDANCE, false);
        },
        function () {
          setStatus("Could not copy the connection link. Select the link and press Ctrl+C.", true);
        }
      );
    } else {
      setStatus("Select the connection link above and press Ctrl+C.", false);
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
        return "Downloading the connection helper" + detail;
      case "verifying":
        return "Checking the downloaded helper" + detail;
      case "starting":
        return "Starting your connection" + detail;
      case "waiting_dns":
        return "Waiting for the new link to become reachable" + detail;
      case "health_checking":
        return "Checking your new link" + detail;
      case "ready":
        return state.auto_copied
          ? "Connection ready and link copied to clipboard. " + HANDOFF_GUIDANCE
          : "Connection ready. " + HANDOFF_GUIDANCE;
      case "ready_dns_warning":
        return "Connection running (local lookup delay). " + HANDOFF_GUIDANCE;
      case "error":
        return "The connection could not start" + detail;
      default:
        return (state.phase || "Working") + detail;
    }
  }

  function showResult(state) {
    urlField.value = state.connector_url || "";
    if (state.auto_copied) {
      autoCopyEl.textContent = "Copied connection link to clipboard automatically (link only).";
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
            " and restarted your private quick connection automatically. " +
            HANDOFF_GUIDANCE;
        } else {
          messageEl.textContent =
            "Rusty Muse restarted your private quick connection with a new link. " +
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
          startBtn.textContent = "Retry connection";
        } else {
          startBtn.hidden = true;
        }
      })
      .catch(function (err) {
        stopPolling();
        setStatus("Could not read the connection status: " + err, true);
        startBtn.hidden = false;
        startBtn.disabled = false;
      });
  }

  startBtn.addEventListener("click", function () {
    startBtn.disabled = true;
    resultEl.hidden = true;
    setStatus("Starting your connection...", false);
    invoke("reconnect_start")
      .then(function () {
        stopPolling();
        pollTimer = setInterval(poll, POLL_MS);
        poll();
      })
      .catch(function (err) {
        setStatus("The connection could not start: " + err, true);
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
