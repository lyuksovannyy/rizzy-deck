// Reports the focused window of KWin to rizzy-deck. SERVICE, PATH and INTERFACE are filled in.
(function () {
    // Plasma 6 has the first name of each pair, Plasma 5 the second.
    var activated = workspace.windowActivated || workspace.clientActivated;
    var current = null;

    function report() {
        var w = current;
        callDBus(SERVICE, PATH, INTERFACE, "Focused",
            w ? "1" : "",
            w ? String(w.resourceClass || w.desktopFileName || w.resourceName || "") : "",
            w ? String(w.caption || "") : "",
            w ? String(w.pid || 0) : "0",
            w ? String(w.internalId || "") : "");
    }

    function activate(w) {
        if (current) {
            // Fails when the window is gone already.
            try { current.captionChanged.disconnect(report); } catch (e) {}
        }
        current = w || null;
        if (current) {
            current.captionChanged.connect(report);
        }
        report();
    }

    activated.connect(activate);
    activate(workspace.activeWindow === undefined ? workspace.activeClient : workspace.activeWindow);
})();
