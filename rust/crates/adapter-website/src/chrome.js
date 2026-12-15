(() => {
    const bridge = window.chrome.webview;
    const post = bridge.postMessage.bind(bridge);
    const callbacks = new Map();
    const listeners = new Set();
    let next = crypto.getRandomValues(new Uint32Array(2));
    let sequence = (next[0] & 0x7ffff) * 0x100000000 + next[1];

    window.ninjafy = true;
    window.chrome.runtime = {
        id: "gdv-live",
        sendMessage(id, message, callback) {
            if (typeof id !== "string") {
                callback = message;
                message = id;
            }
            if (!message || typeof message !== "object") return;
            if (typeof callback === "function") {
                if (callbacks.size === 256) callbacks.delete(callbacks.keys().next().value);
                sequence += 1;
                callbacks.set(sequence, callback);
                post({ ...message, __gdv_callback: sequence });
            } else {
                post(message);
            }
        },
        onMessage: {
            addListener(listener) { listeners.add(listener); },
            removeListener(listener) { listeners.delete(listener); },
            hasListener(listener) { return listeners.has(listener); }
        }
    };
    window.__gdv_website_response = (id, response) => {
        const callback = callbacks.get(id);
        callbacks.delete(id);
        if (callback) callback(response);
    };
    window.__gdv_website_message = (request) => {
        for (const listener of listeners) listener(request, {}, () => {});
    };
    window.addEventListener("pagehide", () => callbacks.clear());
})();
