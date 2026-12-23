(() => {
    // Resolve the current account first. Only follow a broadcast owned by
    // that channel. Never pick an arbitrary live video from the home feed.
    const key = "gdvChannel";
    const channel = sessionStorage.getItem(key);
    const video = new URLSearchParams(location.search).get("v");
    if (location.pathname === "/account") {
        sessionStorage.removeItem(key);
        sessionStorage.removeItem("gdvVideo");
        let requested = false;
        let advancedChannel;
        whenAvailable(() => {
            const signedIn = window.ytcfg?.get?.("LOGGED_IN");
            if (signedIn === false) {
                report("signedOut");
                return true;
            }
            const link = document.querySelector('ytd-settings a[href^="/channel/"], ytd-account-item-renderer a[href^="/channel/"]');
            const id = window.ytcfg?.get?.("CHANNEL_ID") || link?.pathname.split("/")[2] || advancedChannel;
            if (!/^UC[\w-]{22}$/.test(id)) {
                if (!requested && signedIn && document.readyState === "complete") {
                    requested = true;
                    // Some account pages show only a handle. Read the channel link from
                    // the same account's advanced settings, as in the Electron app.
                    fetch("/account_advanced", { cache: "no-store", redirect: "error" })
                        .then(response => response.ok ? response.text() : "")
                        .then(html => {
                            const links = html.matchAll(/"url"\s*:\s*"\/channel\/(UC[\w-]{22})"/g);
                            const ids = new Set(Array.from(links, match => match[1]));
                            if (ids.size === 1) advancedChannel = ids.values().next().value;
                        })
                        .catch(() => {}); // The original page can still finish loading.
                }
                return false;
            }
            sessionStorage.setItem(key, id);
            location.replace("/channel/" + id + "/live");
            return true;
        });
        return;
    }
    if (!/^UC[\w-]{22}$/.test(channel)) return;
    if (location.pathname === "/watch" && /^[\w-]{11}$/.test(video)) {
        whenAvailable(() => {
            const details = window.ytInitialPlayerResponse?.videoDetails;
            if (!details) return false;
            if (details.videoId !== video || details.channelId !== channel || !details.isLiveContent || details.isLive === false) {
                report("offline");
                return true;
            }
            sessionStorage.setItem("gdvVideo", video);
            location.replace("/live_chat?is_popout=1&v=" + video);
            return true;
        });
    } else if (location.pathname === "/live_chat" && video && video === sessionStorage.getItem("gdvVideo")) {
        whenAvailable(() => {
            const list = document.querySelector("yt-live-chat-item-list-renderer #items, yt-live-chat-app #items.yt-live-chat-item-list-renderer");
            if (!list) return false;
            observeChat(channel, list, "yt-live-chat-text-message-renderer, yt-live-chat-paid-message-renderer, yt-live-chat-membership-item-renderer", "#author-name", "#message");
            return true;
        });
    } else {
        // The channel page can redirect to a watch page after document start.
        window.addEventListener("load", () => setTimeout(() => report("offline"), 3000), { once: true });
    }
})();
