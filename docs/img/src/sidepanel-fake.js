// Stands in for the extension's service worker when sidepanel.html is opened as a plain page:
// get_state answers with the editor demo held on Publish now (render_images.sh injects this).
(() => {
  const now = Date.now();
  const step = (summary, status = "ok") => ({ summary, status, tabId: 7, ts: now });
  const state = {
    status: "connected",
    version: "0.1.0",
    mode: "mcp",
    dashboardUrl: "http://127.0.0.1:3130/",
    tabs: [{ id: 7, title: "New story - Draft", url: "http://127.0.0.1:8000/editor/", owner: "agent" }],
    attached: 1,
    anyTab: false,
    approvals: [{
      id: 1,
      summary: 'click "Publish now"',
      origin: "http://127.0.0.1:8000",
      reason: "this click sends POST to 127.0.0.1",
      keys: [],
      expiresAt: now + 110000,
      sending: {
        method: "POST",
        url: "http://127.0.0.1:8000/editor/publish",
        fields: [
          { name: "title", value: "Notes from a browser agent" },
          { name: "body", value: "Druzhe works in your own Chrome and asks before anything it cannot undo." },
          { name: "tags", value: "rust, browsers, agents" },
        ],
        truncated: false,
      },
    }],
    attention: [],
    run: {
      taskId: "editor-demo",
      steps: [
        step('fill "Title"'),
        step('type in "Story body"'),
        step('click "Publish"'),
        step('type "rust," in "Add a topic"'),
        step('type "browsers," in "Add a topic"'),
        step('type "agents," in "Add a topic"'),
        step('click "Publish now"', "held"),
      ],
      count: 7,
      tabId: 7,
      stopping: false,
    },
    takeover: [],
  };
  const listeners = { addListener() {} };
  window.chrome = {
    runtime: { sendMessage: async () => state, onMessage: listeners },
    tabs: { query: async () => [{ id: 7 }], onActivated: listeners },
  };
})();
