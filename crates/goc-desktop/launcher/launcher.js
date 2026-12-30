// The launcher page. It draws itself from one object, the shell's state: asked
// for when the page loads, returned by every command, and sent by the shell
// through window.__desktopState when something changes on its own.
(function () {
  "use strict";

  var name = JSON.parse(document.getElementById("copy").textContent).name;
  var tauri = window.__TAURI__;
  var invoke = tauri && tauri.core && tauri.core.invoke;

  var state = null;
  // The person opened the list, so nothing but their own choice closes it.
  var switching = new URLSearchParams(window.location.search).get("view") === "switcher";
  var editingId = null;
  // The app's form that is drawn, by its serial, and its inputs by field.
  var drawnForm = null;
  var answers = [];
  var sending = false;
  // Of the shell's own, for when a command fails in a way nobody meant. What
  // Tauri says of that is not for the person.
  var UNEXPECTED = "Something went wrong, and this may not have been done. Check before you try again.";

  function $(id) { return document.getElementById(id); }
  var form = $("remote-form");
  var inputName = $("input-name");
  var inputUrl = $("input-url");
  var inputHttpOk = $("input-http-ok");

  function show(el, visible) { el.classList.toggle("hidden", !visible); }
  function message(el, text) {
    el.textContent = text ? String(text) : "";
    show(el, Boolean(text));
  }
  function call(command, args) { return invoke("plugin:goc-desktop|" + command, args || {}); }

  function describe(profile) {
    return profile.url ? profile.name + " · " + profile.url : profile.name;
  }

  // A command's reply can come after news the shell sent later.
  function take(next) {
    if (!state || next.serial > state.serial) state = next;
  }

  function render() {
    var profile = state.active_profile;
    var remote = profile.mode === "remote";
    var view = "switcher";
    if (!switching && state.phase === "connecting") view = "connecting";
    if (!switching && state.phase === "failed") view = "error";

    if (state.form) view = "form";

    ["connecting", "error", "switcher", "form"].forEach(function (v) { show($("view-" + v), v === view); });
    $("panel").classList.toggle("wide", view === "switcher");
    show($("btn-return"), view === "switcher" && state.can_return);
    $("btn-return").textContent = "Back to " + profile.name;

    $("connecting-target").textContent = describe(profile);
    $("status").textContent = state.message;
    $("error-target").textContent = describe(profile);
    $("error-heading").textContent = remote ? "Could not reach the server" : "Could not open " + name;
    $("error").textContent = state.message;
    show($("btn-use-local"), remote);

    message($("notice"), state.notice);
    if (state.private_http) {
      $("http-hosts").textContent = "http:// works for this computer, private networks and Tailscale";
    }
    renderList();
    renderForm(state.form);
  }

  // Only when another one opens: news from the shell must not empty it.
  function renderForm(form) {
    if (!form || form.serial === drawnForm) return;
    drawnForm = form.serial;
    $("app-form-title").textContent = form.title;
    message($("app-form-text"), form.text);
    message($("app-form-error"), "");
    message($("app-form-done"), "");
    $("btn-app-form-submit").textContent = form.submit;
    $("btn-app-form-close").textContent = form.cancel;
    var fields = $("app-form-fields");
    fields.textContent = "";
    answers = form.fields.map(function (field, i) {
      var box = line("field", "");
      var label = document.createElement("label");
      label.htmlFor = "app-form-field-" + i;
      label.textContent = field.label;
      var input = document.createElement("input");
      input.id = label.htmlFor;
      input.type = field.kind;
      input.autocomplete = field.kind === "password" ? "new-password" : "off";
      input.spellcheck = false;
      box.appendChild(label);
      box.appendChild(input);
      fields.appendChild(box);
      return { id: field.id, input: input, secret: field.kind === "password" };
    });
    if (answers.length) answers[0].input.focus();
  }

  function sendForm() {
    if (sending) return;
    sending = true;
    var form = state.form;
    var given = {};
    answers.forEach(function (a) {
      given[a.id] = a.input.value;
      if (a.secret) a.input.value = "";
    });
    var submit = $("btn-app-form-submit");
    submit.disabled = true;
    submit.textContent = form.busy;
    message($("app-form-error"), "");
    message($("app-form-done"), "");
    call("submit_form", { serial: form.serial, answers: given }).then(function (reply) {
      message($(reply.done ? "app-form-done" : "app-form-error"), reply.text);
      if (reply.done) $("btn-app-form-close").textContent = form.close;
    }, function () {
      message($("app-form-error"), UNEXPECTED);
    }).then(function () {
      sending = false;
      submit.disabled = false;
      submit.textContent = form.submit;
    });
  }

  function emptyAppForm() {
    answers.forEach(function (a) { a.input.value = ""; });
  }

  function closeAppForm() {
    emptyAppForm();
    return run("close_form", {}, function () { message($("app-form-error"), UNEXPECTED); });
  }

  function button(label, className, onClick) {
    var b = document.createElement("button");
    b.type = "button";
    b.className = className;
    b.textContent = label;
    b.addEventListener("click", onClick);
    return b;
  }

  function line(className, text) {
    var el = document.createElement("div");
    el.className = className;
    el.textContent = text;
    return el;
  }

  // One row: its lines on the left, its buttons on the right.
  function row(lines, buttons) {
    var li = document.createElement("li");
    li.className = "profile";
    var meta = document.createElement("div");
    meta.className = "profile-meta";
    var actions = document.createElement("div");
    actions.className = "profile-actions";
    lines.forEach(function (l) { meta.appendChild(l); });
    buttons.forEach(function (b) { actions.appendChild(b); });
    li.appendChild(meta);
    li.appendChild(actions);
    return li;
  }

  function editButtons(profile) {
    return [
      button("Edit", "small", function () { openForm(profile); }),
      button("Remove", "danger small", function () { remove(profile.id); }),
    ];
  }

  function renderList() {
    var list = $("profiles");
    list.textContent = "";
    message($("list-error"), "");
    state.profiles.forEach(function (profile) {
      var active = !state.choice_pending && profile.id === state.active_profile.id;
      var title = line("profile-name-row", "");
      title.appendChild(line("profile-name", profile.name));
      if (active) title.appendChild(line("tag active", "In use"));
      var where = profile.url ||
        (state.local_running ? "On this computer · running" : "On this computer");
      var open = button(active ? "Open" : "Connect", active ? "small" : "primary small", function () {
        connect(profile.id);
      });
      list.appendChild(row(
        [title, line("profile-origin", where)],
        profile.url ? [open].concat(editButtons(profile)) : [open]
      ));
    });
    state.rejected_profiles.forEach(function (profile) {
      list.appendChild(row([
        line("profile-name", profile.name),
        line("profile-origin", profile.url),
        line("rejected-note", name + " no longer accepts this address. Edit it to use this server again."),
      ], editButtons(profile)));
    });
  }

  // An http address the shell may accept that is not this computer.
  function needsHttpWarning(url) {
    var match = /^http:\/\/(\[[^\]]*\]|[^:/]*)/i.exec(url.trim());
    return Boolean(state && state.private_http && match && match[1] &&
      !/^(localhost|127\.\d+\.\d+\.\d+|\[::1\])$/i.test(match[1]));
  }

  function openForm(profile) {
    editingId = profile ? profile.id : null;
    $("form-title").textContent = profile ? "Edit server" : "Add a server";
    $("btn-form-submit").textContent = profile ? "Save changes" : "Save and connect";
    show($("btn-form-save"), !profile);
    inputUrl.value = profile ? profile.url : "";
    inputName.value = profile ? profile.name : "";
    inputHttpOk.checked = false;
    show($("http-warning"), needsHttpWarning(inputUrl.value));
    message($("form-error"), "");
    show($("add-row"), false);
    show(form, true);
    inputUrl.focus();
  }

  function closeForm() {
    editingId = null;
    show(form, false);
    show($("add-row"), true);
  }

  // Runs a command and draws the state it returns. `onError` gets what went
  // wrong; the page otherwise stays as it was.
  function run(command, args, onError) {
    return call(command, args).then(function (next) {
      if (next) take(next);
      render();
      return true;
    }, function (err) {
      onError(err);
      return false;
    });
  }

  function listError(err) { message($("list-error"), err); }

  function openSwitcher() {
    switching = true;
    return run("open_switcher", {}, listError);
  }

  function connect(id) {
    closeForm();
    switching = false;
    return run("connect", { id: id }, function (err) {
      switching = true;
      render();
      listError(err);
    });
  }

  function save(andConnect) {
    var url = inputUrl.value.trim();
    if (needsHttpWarning(url) && !inputHttpOk.checked) {
      show($("http-warning"), true);
      message($("form-error"), "Confirm that you understand this connection is not encrypted.");
      return Promise.resolve(false);
    }
    var args = { name: inputName.value.trim(), url: url };
    if (editingId) args.id = editingId; else args.connect = andConnect;
    var command = editingId ? "update_server" : "add_server";
    message($("form-error"), "");
    var before = switching;
    switching = !(andConnect && !editingId);
    return run(command, args, function (err) {
      switching = before;
      message($("form-error"), err);
    }).then(function (saved) {
      if (saved) closeForm();
      return saved;
    });
  }

  function remove(id) {
    switching = true;
    return run("remove_server", { id: id }, listError).then(function (removed) {
      if (removed && editingId === id) closeForm();
    });
  }

  function returnToActive() { return call("return_to_active").catch(listError); }

  window.__desktopState = function (next) {
    take(next);
    render();
  };

  $("btn-switcher-from-connecting").addEventListener("click", openSwitcher);
  $("btn-switcher-from-error").addEventListener("click", openSwitcher);
  $("btn-retry").addEventListener("click", function () { run("retry", {}, listError); });
  $("btn-use-local").addEventListener("click", function () { connect("local"); });
  $("btn-return").addEventListener("click", returnToActive);
  $("btn-add").addEventListener("click", function () { openForm(null); });
  $("btn-form-cancel").addEventListener("click", closeForm);
  $("btn-form-save").addEventListener("click", function () { save(false); });
  inputUrl.addEventListener("input", function () {
    show($("http-warning"), needsHttpWarning(inputUrl.value));
  });
  form.addEventListener("submit", function (e) {
    e.preventDefault();
    save(true);
  });
  $("app-form").addEventListener("submit", function (e) {
    e.preventDefault();
    sendForm();
  });
  $("btn-app-form-close").addEventListener("click", closeAppForm);
  document.addEventListener("keydown", function (e) {
    // While Japanese or Chinese is composed, Escape ends that and nothing else.
    // Safari's last one of it is known only by its code.
    if (e.key !== "Escape" || e.isComposing || e.keyCode === 229) return;
    if (state && state.form) {
      closeAppForm();
      return;
    }
    if (!form.classList.contains("hidden")) closeForm();
    else if (state && state.can_return && !$("view-switcher").classList.contains("hidden")) returnToActive();
  });

  function load() {
    run("get_state", {}, function (err) {
      $("error").textContent = String(err);
      show($("view-connecting"), false);
      show($("view-error"), true);
    });
  }
  // Back and Forward can bring this page back as it was left, with a form that
  // is over since.
  window.addEventListener("pagehide", emptyAppForm);
  window.addEventListener("pageshow", function (e) { if (e.persisted) load(); });
  load();
})();
