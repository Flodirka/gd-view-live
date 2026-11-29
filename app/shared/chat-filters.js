(function (root, factory) {
    var api = factory();
    if (typeof module === 'object' && module.exports) module.exports = api;
    if (root) root.SSNChatFilters = api;
})(typeof window !== 'undefined' ? window : this, function () {
    'use strict';

    // Chat filters set in the GD View Live interface. The hub applies them before delivery, so the
    // dock, the local relay and every overlay page hide the same messages as the chat view.
    function list(value) {
        if (Array.isArray(value)) {
            return value.map(function (entry) {
                return String(entry === undefined || entry === null ? '' : entry).trim().toLowerCase();
            }).filter(Boolean);
        }
        if (value === undefined || value === null) {
            return [];
        }
        return String(value).split(',').map(function (entry) {
            return entry.trim().toLowerCase();
        }).filter(Boolean);
    }

    function hides(message, options) {
        var settings = options || {};
        // Donations and the host's own messages are never hidden: alerts must keep their amount.
        if (!message || message.hasDonation || message.host) return false;
        if (settings.hideBots && message.bot) return true;
        var text = String(message.chatmessage || '').toLowerCase();
        if (!text) return false;
        var name = String(message.chatname || '').toLowerCase();
        if (name && list(settings.mutedUsers).indexOf(name) !== -1) return true;
        var blocked = list(settings.blockedWords);
        for (var i = 0; i < blocked.length; i++) {
            if (text.indexOf(blocked[i]) !== -1) return true;
        }
        return false;
    }

    return { hides: hides, list: list };
});
