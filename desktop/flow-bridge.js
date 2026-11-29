// Bridges the interface's simple event scenarios (trigger + condition + actions) and the engine's
// node graphs (actions/EventFlowSystem.js), so Settings → Event Flow edits the flows that actually
// run. Classic script: loaded before app.js in the interface, exported for the Node tests.
(function (root, factory) {
	var api = factory();
	if (typeof module === "object" && module.exports) {
		module.exports = api;
	}
	if (root) {
		root.SSNFlowBridge = api;
	}
})(typeof window !== "undefined" ? window : this, function () {
	var TRIGGERS = {
		"Chat message": "anyMessage",
		"Follow": "eventNewFollower",
		"Donation": "eventDonation",
		"Membership": "eventNewSubscriber",
		"OBS stream start": "obsStreamStarted",
		"OBS stream stop": "obsStreamStopped",
		"Activity completed": "eventCustom",
		"Manual": "apiTrigger"
	};

	var ACTION_TO_ENGINE = {
		"Send chat message": function (value) { return {actionType: "sendMessage", config: {template: value}}; },
		"Feature message": function () { return {actionType: "featureMessage", config: {}}; },
		"Play sound": function (value) { return {actionType: "playAudioClip", config: {audioUrl: value, volume: 0.35}}; },
		"Webhook": function (value) { return {actionType: "webhook", config: {url: value, method: "POST"}}; },
		"OBS scene": function (value) { return {actionType: "obsChangeScene", config: {sceneName: value}}; },
		"Add points": function (value) { return {actionType: "addPoints", config: {amount: Number(value) || 0}}; },
		"Show widget": function (value) { return {actionType: "showText", config: {text: value}}; }
	};

	var ENGINE_TO_ACTION = {
		sendMessage: "Send chat message",
		featureMessage: "Feature message",
		playAudioClip: "Play sound",
		webhook: "Webhook",
		obsChangeScene: "OBS scene",
		addPoints: "Add points",
		showText: "Show widget"
	};

	function actionValue(node) {
		var config = node.config || {};
		switch (node.actionType) {
			case "sendMessage": return config.template || "";
			case "playAudioClip": return config.audioUrl || "";
			case "webhook": return config.url || "";
			case "obsChangeScene": return config.sceneName || "";
			case "addPoints": return config.amount === undefined ? "" : String(config.amount);
			case "showText": return config.text || "";
			default: return "";
		}
	}

	function triggerLabel(triggerType) {
		if (!triggerType) {
			return "Chat message";
		}
		for (var label in TRIGGERS) {
			if (TRIGGERS[label] === triggerType) {
				return label;
			}
		}
		// Every other chat trigger still edits as a chat message.
		return triggerType.indexOf("message") === 0 || triggerType === "hasDonation" ? "Chat message" : "Manual";
	}

	function toEngineFlow(flow) {
		flow = flow || {};
		var triggerType = TRIGGERS[flow.trigger] || "anyMessage";
		var triggerConfig = {};
		if (flow.trigger === "Chat message" && flow.match) {
			triggerType = "messageContains";
			triggerConfig = {text: String(flow.match)};
		}
		var nodes = [{id: "trigger", type: "trigger", triggerType: triggerType, x: 100, y: 50, config: triggerConfig}];
		var connections = [];
		var previous = "trigger";
		var actions = Array.isArray(flow.actions) ? flow.actions : [];
		for (var i = 0; i < actions.length; i++) {
			var action = actions[i] || {};
			var build = ACTION_TO_ENGINE[action.kind] || ACTION_TO_ENGINE["Send chat message"];
			var node = build(action.value);
			node.id = "action" + (i + 1);
			node.type = "action";
			node.x = 100;
			node.y = 230 + i * 180;
			nodes.push(node);
			connections.push({from: previous, to: node.id});
			previous = node.id;
		}
		var engine = {id: flow.id, name: flow.name || "Unnamed scenario", active: flow.enabled !== false, nodes: nodes, connections: connections};
		if (typeof flow.order === "number") {
			engine.order = flow.order;
		}
		return engine;
	}

	function fromEngineFlow(engine) {
		engine = engine || {};
		var nodes = Array.isArray(engine.nodes) ? engine.nodes : [];
		var trigger = null;
		var actions = [];
		for (var i = 0; i < nodes.length; i++) {
			if (nodes[i].type === "trigger" && !trigger) {
				trigger = nodes[i];
			} else if (nodes[i].type === "action") {
				actions.push({kind: ENGINE_TO_ACTION[nodes[i].actionType] || "Send chat message", value: actionValue(nodes[i])});
			}
		}
		var label = triggerLabel(trigger && trigger.triggerType);
		var match = trigger && trigger.config && trigger.config.text ? String(trigger.config.text) : "";
		return {id: engine.id, name: engine.name || "Unnamed scenario", enabled: engine.active !== false, trigger: label, match: label === "Chat message" ? match : "", actions: actions, order: engine.order};
	}

	return {toEngineFlow: toEngineFlow, fromEngineFlow: fromEngineFlow, triggers: Object.keys(TRIGGERS), actions: Object.keys(ACTION_TO_ENGINE)};
});
