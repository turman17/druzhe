#!/usr/bin/env node
// Generates every channel manifest from distribution/druzhe.json and the Cargo.toml version.
// `--check` reports drift instead of writing (scripts/verify.sh runs it).

const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');

const root = path.resolve(__dirname, '..');
const read = (file) => fs.readFileSync(path.join(root, file));
const spec = JSON.parse(read('distribution/druzhe.json'));
const version = read('Cargo.toml').toString().match(/^version = "([^"]+)"/m)[1];
const check = process.argv.includes('--check');
const portableSchema = 'https://agent-plugins.org/schemas/1.0.0/';
const { name, displayName, description, homepage, repository, author, license, keywords } = spec;
assert(description.length <= 100);
assert(displayName.length <= 30 && spec.shortDescription.length <= 30);
assert.equal(JSON.parse(read('package.json')).mcpName, spec.registryName);
const server = { type: 'stdio', command: spec.launch.command,
  args: spec.launch.args.map((arg) => arg.replace('{version}', version)),
  ...(Object.keys(spec.env).length ? { env: spec.env } : {}) };
const mcp = { mcpServers: { [name]: server } };
const metadata = { name, version, description, author, homepage, repository, license, keywords };
const outputs = new Map();
const put = (file, content) => outputs.set(file, Buffer.from(content));
const json = (file, content) => put(file, `${JSON.stringify(content, null, 2)}\n`);
const bundle = 'plugins/druzhe';
const skillDir = 'skills/druzhe-mcp';

json('server.json', {
  $schema: 'https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json',
  name: spec.registryName, title: displayName, description,
  repository: { url: repository, source: 'github' }, version,
  packages: [{ registryType: 'npm', identifier: name, version, transport: { type: 'stdio' },
    packageArguments: [{ type: 'positional', value: 'mcp' }],
    environmentVariables: Object.entries(spec.env).map(([name, value]) => ({ name, value })) }],
});
json(`${bundle}/plugin.json`, {
  $schema: `${portableSchema}plugin.schema.json`, ...metadata,
  extensions: { 'com.openai': { interface: { displayName, shortDescription: spec.shortDescription,
    longDescription: description, developerName: author.name, websiteURL: homepage,
    composerIcon: './logo.png', logo: './logo.png' } } },
});
json(`${bundle}/mcp.json`, { $schema: `${portableSchema}mcp.schema.json`, ...mcp });
json(`${bundle}/.claude-plugin/plugin.json`, { ...metadata, icon: './logo.png' });
json(`${bundle}/.mcp.json`, mcp);
json('.claude-plugin/marketplace.json', { name, description, owner: author,
  plugins: [{ name, source: `./${bundle}`, description }] });
json('.agents/plugins/marketplace.json', { name, interface: { displayName }, plugins: [
  { name, source: { source: 'local', path: `./${bundle}` },
    policy: { installation: 'AVAILABLE', authentication: 'ON_INSTALL' }, category: 'Productivity' },
] });
put(`${bundle}/${skillDir}/SKILL.md`, read(spec.skill));
for (const [file, source] of Object.entries(spec.skillFiles)) put(`${bundle}/${skillDir}/${file}`, read(source));
put(`${bundle}/logo.png`, read(spec.icon));
put(`${bundle}/LICENSE`, read('LICENSE'));
put(`${bundle}/README.md`, `# ${displayName}\n\n${description}\n\nRequires Node.js/npm and macOS or Linux. Starts \`${server.command} ${server.args.join(' ')}\` over local stdio.\n\nInstall with Claude Code:\n\n\`\`\`sh\nclaude plugin marketplace add turman17/browser-agent\nclaude plugin install druzhe@druzhe\n\`\`\`\n\nCodex can discover this bundle through the repository marketplace.\n\nThe tools drive your own logged-in Chrome, so the Chrome extension must be connected once: run \`druzhe connect\` (install with \`brew install turman17/tap/druzhe\` or the install script in the repository README). Irreversible steps are held until you approve them.\n\n[Source and setup](${repository}) · [License](LICENSE)\n`);

const gemini = { name, version, description, ...mcp, contextFileName: 'DRUZHE.md' };
json('gemini-extension.json', { ...gemini, contextFileName: 'distribution/gemini/DRUZHE.md' });
json('distribution/gemini/gemini-extension.json', gemini);
put('distribution/gemini/LICENSE', read('LICENSE'));
put('distribution/gemini/DRUZHE.md', read(spec.skill).toString().replace(/^---[\s\S]*?---\n/, ''));
for (const [file, source] of Object.entries(spec.skillFiles)) put(`distribution/gemini/${file}`, read(source));

const antigravity = 'integrations/antigravity';
json(`${antigravity}/.antigravity-plugin/plugin.json`, {
  $schema: 'https://antigravity.google/schemas/v1/plugin.json', ...metadata,
  displayName, logo: './logo.png', suggestedPrompts: ['Open my dashboard in Chrome and summarize what is new.'],
});
const { type, ...nativeServer } = server;
json(`${antigravity}/mcp_config.json`, { mcpServers: { [name]: nativeServer } });
for (const file of ['LICENSE', 'logo.png', `${skillDir}/SKILL.md`,
  ...Object.keys(spec.skillFiles).map((file) => `${skillDir}/${file}`)]) {
  put(`${antigravity}/${file}`, outputs.get(`${bundle}/${file}`));
}
put(`${antigravity}/README.md`, `# ${displayName} for Antigravity\n\n${description}\n\nValidate this folder with \`agy plugin validate ./integrations/antigravity --strict\`. The bundled MCP configuration starts \`${server.command} ${server.args.join(' ')}\` on macOS or Linux with Node.js/npm. It drives your own Chrome: run \`druzhe connect\` once to connect the extension. Local loading and partner listing are separate; the owner must submit the plugin for partner review.\n`);

for (const [file, content] of outputs) {
  const target = path.join(root, file);
  if (check) {
    if (!fs.existsSync(target) || !fs.readFileSync(target).equals(content)) {
      console.error(`Manifest drift: ${file}`);
      process.exitCode = 1;
    }
  } else {
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
  }
}
