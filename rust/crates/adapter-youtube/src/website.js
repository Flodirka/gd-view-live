(() => {
    // Resolve the current account first. Only follow a broadcast owned by
    // that channel. Never pick an arbitrary live video from the home feed.
    const key = "gdvChannel";
    const channel = sessionStorage.getItem(key);
    const video = new URLSearchParams(location.search).get("v");
    if (location.pathname === "/account") {
        sessionStorage.removeItem(key);
        whenAvailable(() => {
            if (window.ytcfg?.get("LOGGED_IN") === false) {
                report("signedOut");
                return true;
            }
            const link = document.querySelector('ytd-settings a[href^="/channel/"], ytd-account-item-renderer a[href^="/channel/"]');
            const id = window.ytcfg?.get("CHANNEL_ID") || link?.pathname.split("/")[2];
            if (!/^UC[\w-]{22}$/.test(id)) return false;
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
            if (details.channelId !== channel || !details.isLiveContent || details.isLive === false) {
                report("offline");
                return true;
            }
            sessionStorage.setItem("gdvVideo", video);
            location.replace("/live_chat?is_popout=1&v=" + video);
            return true;
        });
    } else if (location.pathname === "/live_chat" && video && video === sessionStorage.getItem("gdvVideo")) {
        whenAvailable(() => {
            const list = document.querySelector("yt-live-chat-item-list-renderer #items");
            if (!list) return false;
            observeChat(channel, list, "yt-live-chat-text-message-renderer, yt-live-chat-paid-message-renderer, yt-live-chat-membership-item-renderer", "#author-name", "#message");
            return true;
        });
    } else {
        // The channel page can redirect to a watch page after document start.
        window.addEventListener("load", () => setTimeout(() => report("offline"), 3000), { once: true });
    }
})();
