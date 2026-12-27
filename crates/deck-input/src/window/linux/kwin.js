// Reports the focused window of KWin to rizzy-deck. SERVICE, PATH and INTERFACE are filled in.
(function () {
    // Plasma 6 has the first name of each pair, Plasma 5 the second.
    var activated = workspace.windowActivated || workspace.clientActivated;
    // What can change whether a window fills its screen. Not every version has all of them.
    var changes = ["fullScreenChanged", "frameGeometryChanged", "maximizedChanged", "outputChanged",
        "decorationPolicyChanged"];
    var current = null;
    var filled = "";

    function near(a, b) {
        return Math.abs(a - b) < 1;
    }

    function hasFrame(w) {
        // Only the user's choice for the window; it is false for one that asked for no frame itself.
        if (w.noBorder) return false;
        var outer = w.frameGeometry, inner = w.clientGeometry;
        return !inner || !near(outer.width, inner.width) || !near(outer.height, inner.height);
    }

    // "1", "0", or nothing if this KWin does not tell.
    function fills(w) {
        try {
            if (typeof w.fullScreen !== "boolean") return "";
            if (w.fullScreen) return "1";
            // Many games are windows without a frame that are as large as the screen. So are the
            // desktop itself, and a maximized window where there is no panel. KWin also maximizes an
            // X11 window of that size if its size can be changed, so such a game is not noticed.
            if (!w.normalWindow || w.maximizeMode || hasFrame(w)) return "0";
            var g = w.frameGeometry;
            var s = w.output ? w.output.geometry : workspace.clientArea(KWin.FullScreenArea, w);
            return near(g.x, s.x) && near(g.y, s.y) && near(g.width, s.width)
                && near(g.height, s.height) ? "1" : "0";
        } catch (e) {
            return "";
        }
    }

    function report() {
        var w = current;
        filled = w ? fills(w) : "";
        callDBus(SERVICE, PATH, INTERFACE, "Focused",
            w ? "1" : "",
            w ? String(w.resourceClass || w.desktopFileName || w.resourceName || "") : "",
            w ? String(w.caption || "") : "",
            w ? String(w.pid || 0) : "0",
            w ? String(w.internalId || "") : "",
            filled);
    }

    // Comes many times a second while a window is moved.
    function resized() {
        if (current && fills(current) !== filled) report();
    }

    function activate(w) {
        if (current) {
            // Fails when the window is gone already.
            try { current.captionChanged.disconnect(report); } catch (e) {}
            changes.forEach(function (name) {
                try { current[name].disconnect(resized); } catch (e) {}
            });
        }
        current = w || null;
        if (current) {
            current.captionChanged.connect(report);
            changes.forEach(function (name) {
                try { current[name].connect(resized); } catch (e) {}
            });
        }
        report();
    }

    activated.connect(activate);
    activate(workspace.activeWindow === undefined ? workspace.activeClient : workspace.activeWindow);
})();
