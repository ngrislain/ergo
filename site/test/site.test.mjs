import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { resolve } from "node:path";
import test from "node:test";
import {
  packageSource,
  packageTokens,
  DEFAULT_MCP_PACKAGE,
} from "../src/package-source.mjs";

const dist = resolve(import.meta.dirname, "../dist");
const text = (path) => readFile(resolve(dist, path), "utf8");

test("all public pages have legal navigation and deployable static content", async () => {
  for (const path of [
    "index.html",
    "privacy/index.html",
    "terms/index.html",
    "404.html",
  ]) {
    const html = await text(path);
    assert.match(html, /href="\/privacy\/"/);
    assert.match(html, /href="\/terms\/"/);
    assert.match(html, /<main[^>]*id="main"|<main id="main"/);
    assert.doesNotMatch(html, /<!-- site:/);
    assert.doesNotMatch(html, /<script[^>]+src="https?:/);
    assert.doesNotMatch(html, /fonts\.(googleapis|gstatic)\.com/);
  }
  assert.equal((await text("CNAME")).trim(), "www.ergosandbox.com");
  await text(".nojekyll");
  assert.match(await text("licenses/dm-sans.txt"), /SIL OPEN FONT LICENSE/);
  assert.match(await text("licenses/manrope.txt"), /SIL OPEN FONT LICENSE/);
});

test("agent setup uses a human-issued token and the canonical API origin", async () => {
  const html = await text("index.html");
  const json = html.match(/<code id="mcp-config">([\s\S]*?)<\/code>/)?.[1];
  assert.ok(json, "MCP configuration must be readable without JavaScript");
  const configuration = JSON.parse(json);
  const server = configuration.mcpServers.ergo;
  assert.equal(server.env.ERGO_PUBLISH_URL, "https://ergosandbox.com");
  assert.equal(
    server.env.ERGO_PUBLISH_TOKEN_FILE,
    "/absolute/path/ergo-mcp-token",
  );
  assert.equal(server.command, "ergo-mcp");
  assert.match(html, /id="install-server"/);
  assert.match(html, /npm install --global/);
  const guide = await text("llms.txt");
  const displayed = guide.match(/^export ERGO_MCP_PACKAGE='([^']+)'/m)?.[1];
  assert.ok(displayed);
  assert.ok(html.includes(packageSource(displayed)));
  if (process.env.ERGO_MCP_PACKAGE)
    assert.equal(displayed, process.env.ERGO_MCP_PACKAGE);
  assert.doesNotMatch(html, /cargo build|rustup target|%ERGO_MCP_PACKAGE/);
  assert.match(html, /id="start-server"/);
  assert.match(html, /Copy command/);
  assert.match(html, /https:\/\/ergosandbox\.com\/login#connect/);
  assert.doesNotMatch(html, /npx -y @ngrislain/);
  assert.match(guide, /no public remote MCP endpoint/);
  assert.match(guide, /not automatically retry/);
  assert.match(guide, /one public Ergo Sandbox/);
  assert.match(guide, /X-Ergo-Request: 1/);
});

test("one package-source setting switches GitHub downloads to npm", () => {
  assert.equal(packageSource(), DEFAULT_MCP_PACKAGE);
  const npm = "@ngrislain/ergo-mcp@0.3.1";
  assert.equal(packageSource(npm), npm);
  assert.match(
    packageTokens("export ERGO_MCP_PACKAGE=%ERGO_MCP_PACKAGE_SHELL%", npm),
    /'@ngrislain\/ergo-mcp@0.3.1'/,
  );
  assert.throws(() => packageSource("github:ngrislain/ergo"));
  assert.throws(() =>
    packageSource(
      "https://token@github.com/ngrislain/ergo/releases/download/v1/pkg.tgz",
    ),
  );
});

test("plugin onboarding uses native installers without a manual checkout", async () => {
  const html = await text("index.html");
  const guide = await text("llms.txt");
  const json = html.match(/<code id="plugin-opencode">([\s\S]*?)<\/code>/)?.[1];
  assert.ok(json, "OpenCode plugin configuration must be readable without JavaScript");
  const configuration = JSON.parse(json);
  assert.equal(configuration.$schema, "https://opencode.ai/config.json");
  // Public installation snippets keep their verified npm pin until the next
  // release is actually published. They need not match the source checkout.
  const release = configuration.plugins?.[0]?.match(/^@ngrislain\/opencode-ergo@(\d+\.\d+\.\d+)$/)?.[1];
  assert.ok(release, "OpenCode onboarding must pin a stable release");
  assert.deepEqual(configuration.plugins, [`@ngrislain/opencode-ergo@${release}`]);
  assert.match(html, /id="tab-plugin"[^>]*aria-selected="true"/);
  assert.match(html, /id="panel-plugin"[^>]*aria-labelledby="tab-plugin"/);
  assert.match(html, /id="panel-mcp"[^>]*hidden/);
  assert.match(html, /id="panel-api"[^>]*hidden/);
  for (const content of [html, guide]) {
    assert.doesNotMatch(content, /git clone|not yet published|ERGO_PLUGIN_VERSION/);
    assert.ok(content.includes(`@ngrislain/opencode-ergo@${release}`));
    assert.ok(content.includes(`npx @ngrislain/ergo-mcp@${release} --login --publish-url https://ergosandbox.com`));
    assert.match(content, /claude plugin marketplace add ngrislain\/ergo/);
    assert.match(content, /claude plugin install ergo@ergo/);
    assert.match(content, /codex plugin marketplace add ngrislain\/ergo/);
    assert.match(content, /\/ergo:build/);
    assert.match(content, /\.agents\/plugins\/marketplace\.json/);
    assert.match(content, /@ergo-build/);
    assert.ok(content.includes(`pi install npm:@ngrislain/ergo-pi@${release}`));
    assert.match(content, /\/skill:build/);
    assert.match(content, /get_lego_models/);
    assert.match(content, /get_build_feedback/);
    assert.match(content, /shared_commit/);
    assert.match(content, /view_url/);
    assert.doesNotMatch(content, /\.\/plugins\/opencode-ergo|pi install \.\/plugins\/ergo-pi/);
  }
  for (const client of ["claude", "openai", "opencode", "pi"]) {
    assert.match(html, new RegExp(`data-plugin-client="${client}"`));
  }
});

test("copy buttons and connection tabs point to unique, readable content", async () => {
  const html = await text("index.html");
  const ids = [...html.matchAll(/\bid="([^"]+)"/g)].map((match) => match[1]);
  assert.equal(new Set(ids).size, ids.length, "HTML IDs must be unique");
  for (const [, target] of html.matchAll(/data-copy="([^"]+)"/g)) {
    assert.ok(ids.includes(target), `Missing copy target ${target}`);
  }
  for (const name of ["plugin", "mcp", "api"]) {
    assert.match(html, new RegExp(`id="tab-${name}"[^>]*aria-controls="panel-${name}"`));
    assert.match(html, new RegExp(`id="panel-${name}"[^>]*aria-labelledby="tab-${name}"`));
  }
});

test("privacy and terms describe current credential and sharing semantics", async () => {
  const privacy = (await text("privacy/index.html")).replace(/\s+/g, " ");
  const terms = (await text("terms/index.html")).replace(/\s+/g, " ");
  assert.match(privacy, /does not persist Google access or refresh tokens/);
  assert.match(privacy, /Logging out does not individually revoke/);
  assert.match(privacy, /not currently implemented/);
  assert.match(terms, /not professional engineering advice/);
  assert.match(terms, /one public Ergo Sandbox/);
});

test("the Pages artifact contains no dotenv, state, or infrastructure files", async () => {
  async function walk(path = "") {
    for (const entry of await readdir(resolve(dist, path), {
      withFileTypes: true,
    })) {
      const name = path ? `${path}/${entry.name}` : entry.name;
      assert.doesNotMatch(
        name,
        /(^|\/)(\.env(?:\.|$)|infra(?:\/|$))|\.tfvars(?:\.|$)|\.tfstate(?:\.|$)|\.tfplan$/,
      );
      if (entry.isDirectory()) await walk(name);
    }
  }
  await walk();
});

test("landing uses the navigator's engine and canonical logo", async () => {
  const packageJson = JSON.parse(
    await readFile(resolve(import.meta.dirname, "../package.json"), "utf8"),
  );
  const engine = `engine/v${packageJson.version}`;
  const logo = await readFile(
    resolve(import.meta.dirname, "../../web/favicon.svg"),
    "utf8",
  );
  assert.equal(await text("favicon.svg"), logo);
  const bindings = await text(`${engine}/ergo_client.js`);
  assert.match(bindings, /class LandingPreview/);
  const wasm = await readFile(resolve(dist, `${engine}/ergo_client_bg.wasm`));
  assert.deepEqual([...wasm.subarray(0, 4)], [0, 97, 115, 109]);
  assert.equal(packageJson.dependencies.three, undefined);
  assert.match(await text("index.html"), /img src="\/favicon.svg"/);
});
