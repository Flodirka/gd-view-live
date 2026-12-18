async (channel) => {
    const video = new URLSearchParams(location.search).get("v");
    if (location.pathname !== "/live_chat" || !video || !/^[\w-]{11}$/.test(video) ||
        sessionStorage.getItem("gdvChannel") !== channel ||
        sessionStorage.getItem("gdvVideo") !== video) return {};

    const response = await fetch("/watch?v=" + video, {
        cache: "no-store",
        redirect: "error",
        signal: AbortSignal.timeout(6000),
    });
    if (!response.ok) throw new Error("YouTube watch page unavailable");

    const page = document.createElement("template");
    page.innerHTML = await response.text();
    function read(name) {
        const assignment = new RegExp("^\\s*(?:var\\s+)?" + name + "\\s*=\\s*(\\{[\\s\\S]*\\})\\s*;?\\s*$");
        for (const script of page.content.querySelectorAll("script:not([src])")) {
            const match = script.textContent.match(assignment);
            if (match) return JSON.parse(match[1]);
        }
    }

    const player = read("ytInitialPlayerResponse");
    const details = player?.videoDetails;
    if (details?.videoId !== video || details.channelId !== channel) return {};

    const metadata = player.microformat?.playerMicroformatRenderer;
    const broadcast = metadata?.liveBroadcastDetails;
    const live = broadcast?.isLiveNow ?? details.isLive;
    if (live === false) return { live: false };
    if (live !== true) return {};

    const data = read("ytInitialData");
    const rows = data?.contents?.twoColumnWatchNextResults?.results?.results?.contents || [];
    const primary = rows.find(row => row.videoPrimaryInfoRenderer)?.videoPrimaryInfoRenderer;
    const count = primary?.viewCount?.videoViewCountRenderer;
    const exactCount = count?.isLive === true && typeof count.originalViewCount === "string" &&
        /^\d+$/.test(count.originalViewCount);
    const viewers = exactCount ? Number(count.originalViewCount) : undefined;
    // The largest preview up to 480 pixels wide; the list runs small to large.
    const pictures = (details.thumbnail?.thumbnails || [])
        .filter(item => typeof item?.url === "string" && item.url.startsWith("https://"));
    const picture = pictures.filter(item => !(item.width > 480)).pop() || pictures[0];
    return {
        live: true,
        title: details.title,
        category: typeof metadata?.category === "string" ? metadata.category : undefined,
        tags: Array.isArray(details.keywords) ? details.keywords.filter(tag => typeof tag === "string") : undefined,
        viewers: viewers <= 4294967295 ? viewers : undefined,
        description: typeof details.shortDescription === "string" ? details.shortDescription : undefined,
        thumbnail: picture?.url,
    };
}
