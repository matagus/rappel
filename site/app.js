/* Rappel landing page — progressive enhancement only.
   The page is fully usable without this file:
   - theme follows the system (color-scheme + light-dark())
   - screenshots link to their full-size images
   - install commands are plain selectable text
   - FAQ uses native <details> */
(function () {
  "use strict";

  var root = document.documentElement;

  /* ---------- Theme: auto → light → dark ---------- */
  var themeBtn = document.getElementById("theme-toggle");
  var MODES = ["auto", "light", "dark"];
  var LABELS = {
    auto: "Color theme: auto (follow system). Activate to switch to light.",
    light: "Color theme: light. Activate to switch to dark.",
    dark: "Color theme: dark. Activate to switch to auto (follow system)."
  };

  function storedTheme() {
    try { return localStorage.getItem("rappel-theme"); } catch (e) { return null; }
  }

  function applyTheme(mode) {
    if (mode === "light" || mode === "dark") root.dataset.theme = mode;
    else delete root.dataset.theme;
    themeBtn.dataset.mode = mode;
    themeBtn.setAttribute("aria-label", LABELS[mode]);
    try {
      if (mode === "auto") localStorage.removeItem("rappel-theme");
      else localStorage.setItem("rappel-theme", mode);
    } catch (e) { /* ignore */ }
  }

  if (themeBtn) {
    var initial = storedTheme();
    applyTheme(initial === "light" || initial === "dark" ? initial : "auto");
    themeBtn.addEventListener("click", function () {
      var next = MODES[(MODES.indexOf(themeBtn.dataset.mode) + 1) % MODES.length];
      applyTheme(next);
    });
  }

  /* ---------- Copy install commands ---------- */
  var status = document.getElementById("copy-status");

  document.querySelectorAll(".copy").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var pre = document.getElementById(btn.dataset.copy);
      if (!pre) return;
      var text = pre.textContent.trim();
      var originalLabel = btn.getAttribute("aria-label");
      var done = function (ok) {
        var label = btn.querySelector(".copy-label");
        btn.classList.toggle("copied", ok);
        if (label) label.textContent = ok ? "Copied!" : "Select & copy";
        // Keep the visible text inside the accessible name (WCAG 2.5.3).
        btn.setAttribute("aria-label", (ok ? "Copied! " : "Select & copy ") + originalLabel.replace(/^Copy /, ""));
        if (status) status.textContent = ok ? "Install commands copied to clipboard." : "Copy failed; select the text manually.";
        setTimeout(function () {
          btn.classList.remove("copied");
          if (label) label.textContent = "Copy";
          btn.setAttribute("aria-label", originalLabel);
        }, 1800);
      };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(function () { done(true); }, function () { done(false); });
      } else {
        done(false);
      }
    });
  });

  /* ---------- Screenshot lightbox (native <dialog>) ---------- */
  var dialog = document.getElementById("lightbox");
  var dialogImg = document.getElementById("lightbox-img");
  var dialogCaption = document.getElementById("lightbox-caption");
  var PLACEHOLDER = "data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==";

  if (dialog && typeof dialog.showModal === "function") {
    document.querySelectorAll("[data-lightbox]").forEach(function (link) {
      link.addEventListener("click", function (ev) {
        ev.preventDefault();
        var img = link.querySelector("img");
        var figure = link.closest("figure");
        var caption = figure ? figure.querySelector("figcaption") : null;
        dialogImg.src = link.dataset.full || link.href;
        dialogImg.alt = img ? img.alt : "";
        dialogCaption.textContent = caption ? caption.textContent : "";
        dialog.showModal();
      });
    });
    dialog.querySelector(".lightbox-close").addEventListener("click", function () { dialog.close(); });
    dialog.addEventListener("click", function (ev) {
      if (ev.target === dialog) dialog.close(); // backdrop click
    });
    dialog.addEventListener("close", function () { dialogImg.src = PLACEHOLDER; });
  }

  /* ---------- Reveal on scroll ---------- */
  var revealEls = document.querySelectorAll(".reveal");
  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  if (!reduceMotion && "IntersectionObserver" in window) {
    var io = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) {
          entry.target.classList.add("visible");
          io.unobserve(entry.target);
        }
      });
    }, { threshold: 0.12, rootMargin: "0px 0px -40px 0px" });
    revealEls.forEach(function (el) { io.observe(el); });
  } else {
    revealEls.forEach(function (el) { el.classList.add("visible"); });
  }
})();
