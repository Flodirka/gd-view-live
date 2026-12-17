// Installed only in the top-level chat document by the page host.
const report = (event, data = {}) => window.chrome.webview.postMessage({ event, ...data });
function observeChat(channel, list, row, name, body) {
    const seen = new WeakSet();
    function read(node) {
        if (seen.has(node)) return;
        const author = node.querySelector(name);
        const content = node.querySelector(body);
        if (!author || !content) return;
        const copy = content.cloneNode(true);
        for (const image of copy.querySelectorAll("img")) image.replaceWith(image.alt || "");
        const text = copy.textContent.trim();
        if (!text || !author.textContent.trim()) return;
        seen.add(node);
        report("chat", { name: author.textContent.trim().slice(0, 128), text: text.slice(0, 2048) });
    }
    new MutationObserver(records => {
        for (const record of records) {
            for (const added of record.addedNodes) {
                const node = added.nodeType === 1 ? added : added.parentElement;
                if (!node) continue;
                const line = node.closest(row);
                if (line) read(line);
                else for (const child of node.querySelectorAll(row)) read(child);
            }
        }
    }).observe(list, { childList: true, subtree: true });
    report("ready", { channel });
    window.addEventListener("pagehide", () => report("lost"), { once: true });
    const check = setInterval(() => {
        if (!list.isConnected || !navigator.onLine) {
            clearInterval(check);
            report("lost");
        }
    }, 3000);
}
function whenAvailable(find) {
    const timer = setInterval(() => {
        if (find()) clearInterval(timer);
    }, 300);
}
