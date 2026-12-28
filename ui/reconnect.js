(function () {
  "use strict";

  function invoke(cmd, args) {
    if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === "function") {
      return window.__TAURI_INTERNALS__.invoke(cmd, args || {});
    }
    return Promise.reject(new Error("Tauri IPC is unavailable."));
  }

  const POLL_MS = 1000;
  const REVEAL_MS = 30000;
  const READY_PHASES = ["ready", "ready_dns_warning"];

  const startBtn = document.getElementById("btn-start");
  const optionsBtn = document.getElementById("btn-options");
  const laterBtn = document.getElementById("btn-later");
  const statusEl = document.getElementById("status");
  const messageEl = document.getElementById("message");
  const resultEl = document.getElementById("result");
  const urlField = document.getElementById("connector-url");
  const tokenField = document.getElementById("token");
  const showTokenBtn = document.getElementById("btn-show-token");
  const copyUrlBtn = document.getElementById("btn-copy-url");
  const copyTokenBtn = document.getElementById("btn-copy-token");

  let pollTimer = null;
  let revealTimer = null;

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

  // The token stays masked. Show reveals it for 30 seconds or until the
  // window loses focus. Copy never unmasks it.
  function hideToken() {
    if (revealTimer) {
      clearTimeout(revealTimer);
      revealTimer = null;
    }
    tokenField.type = "password";
    showTokenBtn.textContent = "Show";
    showTokenBtn.setAttribute("aria-pressed", "false");
  }

  showTokenBtn.setAttribute("aria-pressed", "false");
  showTokenBtn.addEventListener("click", function () {
    if (tokenField.type === "text") {
      hideToken();
      return;
    }
    tokenField.type = "text";
    showTokenBtn.textContent = "Hide";
    showTokenBtn.setAttribute("aria-pressed", "true");
    revealTimer = setTimeout(hideToken, REVEAL_MS);
  });
  window.addEventListener("blur", hideToken);

  function copyValue(value, label) {
    if (!value) {
      return;
    }
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(value).then(
        function () {
          setStatus(label + " copied.", false);
        },
        function () {
          setStatus("Could not copy the " + label.toLowerCase() + ".", true);
        }
      );
    } else {
      setStatus("Copying is not available here. Use Rusty Options instead.", true);
    }
  }

  copyUrlBtn.addEventListener("click", function () {
    copyValue(urlField.value, "Connector URL");
  });
  copyTokenBtn.addEventListener("click", function () {
    copyValue(tokenField.value, "Bearer token");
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
        return "Tunnel ready. Paste the new values into muse.ai.";
      case "ready_dns_warning":
        return "Tunnel running, but local DNS has not caught up yet" + detail;
      case "error":
        return "The tunnel could not start" + detail;
      default:
        return (state.phase || "Working") + detail;
    }
  }

  function showResult(state) {
    urlField.value = state.connector_url || "";
    tokenField.value = state.token || "";
    hideToken();
    resultEl.hidden = false;
  }

  function poll() {
    invoke("reconnect_get_state")
      .then(function (state) {
        if (state.version) {
          messageEl.textContent =
            "Rusty Muse installed version " +
            state.version +
            " and restarted the built-in quick tunnel automatically. The quick-tunnel Connector URL has changed, so muse.ai needs the new URL (your persistent bearer token stays the same unless you rotate it).";
        }
        const ready = READY_PHASES.indexOf(state.phase) !== -1;
        setStatus(phaseText(state), state.phase === "error");
        if (ready && state.connector_url && state.token) {
          stopPolling();
          startBtn.hidden = true;
          showResult(state);
          laterBtn.textContent = "Close";
          urlField.focus();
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
