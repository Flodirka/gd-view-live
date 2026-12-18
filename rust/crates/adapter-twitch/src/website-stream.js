async (channel) => {
    const chat = location.pathname.match(/^\/popout\/([a-z0-9_]{1,25})\/chat\/?$/i);
    if (!chat || chat[1].toLowerCase() !== channel.toLowerCase()) return {};

    const response = await fetch("/" + encodeURIComponent(channel), {
        cache: "no-store",
        redirect: "error",
        signal: AbortSignal.timeout(6000),
    });
    if (!response.ok) throw new Error("Twitch channel page unavailable");
    const page = document.createElement("template");
    page.innerHTML = await response.text();

    if (page.content.querySelector(".channel-root__player--offline")) return { live: false };

    const count = page.content.querySelector('[data-a-target="animated-channel-viewers-count"]');
    if (!count && !page.content.querySelector(".channel-status-info--live")) return {};
    const title = page.content.querySelector('[data-a-target="stream-title"]')?.textContent.trim();
    const category = page.content.querySelector('[data-a-target="stream-game-link"], [data-a-target="stream-category-link"]')?.textContent.trim();
    const labels = page.content.querySelectorAll('[data-a-target="stream-tag"], [data-a-target^="stream-tag-"], [data-a-target="stream-tags"] a');
    const tags = [...new Set(Array.from(labels, node => node.textContent.trim()).filter(Boolean))];
    const text = count?.textContent.trim() || "";
    const exactCount = /^\d+$|^\d{1,3}(?:[,\u00a0\u202f ]\d{3})+$/.test(text);
    const viewers = exactCount ? Number(text.replace(/\D/g, "")) : undefined;
    return { live: true, title, category, tags: tags.length ? tags : undefined, viewers: viewers <= 4294967295 ? viewers : undefined };
}
