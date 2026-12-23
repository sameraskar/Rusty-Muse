(function () {
  "use strict";

  function invoke(cmd, args) {
    if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === "function") {
      return window.__TAURI_INTERNALS__.invoke(cmd, args || {});
    }
    return Promise.reject(new Error("Tauri IPC is unavailable."));
  }

  function appendInline(parent, text) {
    // Renders **bold** and `code` using safe DOM nodes only (no innerHTML).
    const pattern = /(`[^`]+`|\*\*[^*]+\*\*)/g;
    let last = 0;
    let match;
    while ((match = pattern.exec(text)) !== null) {
      if (match.index > last) {
        parent.appendChild(document.createTextNode(text.slice(last, match.index)));
      }
      const token = match[0];
      if (token.startsWith("`") && token.endsWith("`")) {
        const code = document.createElement("code");
        code.textContent = token.slice(1, -1);
        parent.appendChild(code);
      } else if (token.startsWith("**") && token.endsWith("**")) {
        const strong = document.createElement("strong");
        strong.textContent = token.slice(2, -2);
        parent.appendChild(strong);
      }
      last = pattern.lastIndex;
    }
    if (last < text.length) {
      parent.appendChild(document.createTextNode(text.slice(last)));
    }
  }

  function renderNotes(container, markdown) {
    while (container.firstChild) {
      container.removeChild(container.firstChild);
    }
    const raw = (markdown || "").trim();
    if (!raw) {
      const p = document.createElement("p");
      p.textContent = "No release notes were included for this version.";
      container.appendChild(p);
      return;
    }

    const lines = raw.split(/\r?\n/);
    let currentList = null;
    let listTag = null;
    let paraLines = [];

    function flushParagraph() {
      if (!paraLines.length) return;
      const p = document.createElement("p");
      appendInline(p, paraLines.join(" "));
      container.appendChild(p);
      paraLines = [];
    }

    function flushList() {
      if (!currentList) return;
      container.appendChild(currentList);
      currentList = null;
      listTag = null;
    }

    lines.forEach(function (rawLine) {
      const line = rawLine.trim();
      if (!line) {
        flushParagraph();
        flushList();
        return;
      }
      if (line.startsWith("### ")) {
        flushParagraph();
        flushList();
        const h = document.createElement("h3");
        h.textContent = line.slice(4).trim();
        container.appendChild(h);
        return;
      }
      if (line.startsWith("## ") || line.startsWith("# ")) {
        flushParagraph();
        flushList();
        const h = document.createElement("h2");
        h.textContent = line.replace(/^#+\s*/, "").trim();
        container.appendChild(h);
        return;
      }
      if (line.startsWith("- ") || line.startsWith("* ")) {
        flushParagraph();
        if (listTag !== "ul") {
          flushList();
          currentList = document.createElement("ul");
          listTag = "ul";
        }
        const li = document.createElement("li");
        appendInline(li, line.slice(2).trim());
        currentList.appendChild(li);
        return;
      }
      const numMatch = line.match(/^\d+\.\s+(.*)$/);
      if (numMatch) {
        flushParagraph();
        if (listTag !== "ol") {
          flushList();
          currentList = document.createElement("ol");
          listTag = "ol";
        }
        const li = document.createElement("li");
        appendInline(li, numMatch[1].trim());
        currentList.appendChild(li);
        return;
      }
      flushList();
      paraLines.push(line);
    });

    flushParagraph();
    flushList();
  }

  function respond(choice) {
    invoke("update_respond", { choice: choice }).catch(function () {
      window.close();
    });
  }

  const installBtn = document.getElementById("btn-install");
  const laterBtn = document.getElementById("btn-later");
  const notesBtn = document.getElementById("btn-notes");

  installBtn.addEventListener("click", function () {
    respond("install");
  });
  laterBtn.addEventListener("click", function () {
    respond("later");
  });
  notesBtn.addEventListener("click", function () {
    respond("notes");
  });

  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape") {
      respond("later");
    }
  });

  invoke("update_get_offer")
    .then(function (offer) {
      document.getElementById("title").textContent = "Rusty Muse " + offer.version + " is ready";
      document.getElementById("channel").textContent = offer.channel;
      document.getElementById("version-meta").textContent =
        "Current version: " + offer.current_version + "   New version: " + offer.version;
      installBtn.textContent = offer.manual_only ? "Download release" : "Install now";
      renderNotes(document.getElementById("notes"), offer.notes);
      // Later is the safe default: Enter on an unread popup must not install.
      laterBtn.focus();
    })
    .catch(function (err) {
      // version-meta is the live region, so the failure is announced.
      document.getElementById("version-meta").textContent = "Could not load update details.";
      laterBtn.focus();
      const notesEl = document.getElementById("notes");
      while (notesEl.firstChild) {
        notesEl.removeChild(notesEl.firstChild);
      }
      const p = document.createElement("p");
      p.className = "error-msg";
      p.textContent = "Could not load update details: " + err;
      notesEl.appendChild(p);
    });
})();
