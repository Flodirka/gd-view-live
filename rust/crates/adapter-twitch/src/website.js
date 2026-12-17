(() => {
    const match = location.pathname.match(/^\/popout\/([a-z0-9_]{1,25})\/chat\/?$/i);
    if (!match) return;
    whenAvailable(() => {
        if (document.querySelector('[data-a-target="login-button"]')) {
            report("signedOut");
            return true;
        }
        const list = document.querySelector('.chat-scrollable-area__message-container, [data-test-selector="chat-scrollable-area__message-container"]');
        if (!list) return false;
        observeChat(match[1], list, ".chat-line__message", ".chat-author__display-name",
            '[data-a-target="chat-line-message-body"], [data-test-selector="chat-line-message-body"]');
        return true;
    });
})();
