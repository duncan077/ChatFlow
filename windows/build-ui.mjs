import { build } from "esbuild";
import { cp, mkdir, readFile, writeFile } from "node:fs/promises";
await mkdir("dist", { recursive: true });
for (const file of ["index.html", "style.css", "app.js", "profiles.js", "history.js", "assets.js", "chat-tools.js", "roles.js"])
  await cp("ui/" + file, "dist/" + file);
await build({entryPoints:["ui/composer.js"],outfile:"dist/composer.js",bundle:true,format:"iife",globalName:"ChatComposer",minify:true});
await build({
  entryPoints: ["ui/calls.js"],
  outfile: "dist/calls.js",
  bundle: true,
  platform: "browser",
  format: "iife",
  minify: true,
  legalComments: "eof",
});
const rnnoiseRoot = "node_modules/@sapphi-red/web-noise-suppressor/dist/";
await cp(rnnoiseRoot + "rnnoise/workletProcessor.js","dist/rnnoise-processor.js");
await cp(rnnoiseRoot + "rnnoise.wasm","dist/rnnoise.wasm");
await cp("ui/voice-worklet.js","dist/voice-worklet.js");
const mobile = "../harmony/entry/src/main/resources/rawfile";
await mkdir(mobile, { recursive: true });
const rawHtml = await readFile("dist/index.html", "utf8");
const html = rawHtml.replace(
  '<script defer src="calls.js">',
  '<script defer src="mobile.js"></script><script defer src="calls.js">',
);
if (html === rawHtml) throw new Error("Failed to inject mobile.js into dist/index.html");
const mobileCsp =
  "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self' wss: ws://localhost:* ws://127.0.0.1:* ws://[::1]:*; style-src 'self'; media-src 'self' blob:; img-src 'self' data: blob: https:; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";
const mobileHtml = html.replace(
  "<title>",
  `<meta http-equiv="Content-Security-Policy" content="${mobileCsp}"><title>`,
);
if (mobileHtml === html) throw new Error("Failed to inject Content-Security-Policy into mobile index.html");
await writeFile(mobile + "/index.html", mobileHtml);
for (const asset of ["calls.js", "composer.js", "app.js", "profiles.js", "history.js", "assets.js", "chat-tools.js", "roles.js", "style.css","rnnoise-processor.js","voice-worklet.js","rnnoise.wasm"])
  await cp("dist/" + asset, mobile + "/" + asset);
let appVersion = "0.1.0";
try {
  const harmonyApp = JSON.parse(await readFile("../harmony/AppScope/app.json5", "utf8"));
  if (typeof harmonyApp?.app?.versionName === "string") appVersion = harmonyApp.app.versionName;
} catch {
  try {
    const pkg = JSON.parse(await readFile("package.json", "utf8"));
    if (typeof pkg?.version === "string") appVersion = pkg.version;
  } catch {}
}
await build({
  entryPoints: ["ui/mobile.js"],
  outfile: mobile + "/mobile.js",
  bundle: true,
  minify: true,
  format: "iife",
  define: { __APP_VERSION__: JSON.stringify(appVersion) },
});
