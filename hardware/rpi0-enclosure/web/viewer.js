// Exploded view of the Raspberry Pi Zero enclosures (with the Pi, or the
// standalone one): the GLB files of enclosure.py --web (manifest.json), one
// group of parts each, moved apart along y by the slider.
import * as THREE from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { DRACOLoader } from "three/addons/loaders/DRACOLoader.js";
import { RoomEnvironment } from "three/addons/environments/RoomEnvironment.js";

const canvas = document.getElementById("view");
const stage = document.getElementById("stage");
const status = document.getElementById("status");
const slider = document.getElementById("explode");

const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, alpha: true });
renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
// Neutral tone mapping keeps light colours light without washing them out
// (ACES pushes near-white to white).
renderer.toneMapping = THREE.NeutralToneMapping;

const scene = new THREE.Scene();
// Lit like a CAD viewer: a key light from the upper left of the view, which
// turns with the camera, so faces at different angles (engraved text, edges)
// differ in brightness from any side; little ambient light. The room only
// gives metals something to reflect.
scene.environment = new THREE.PMREMGenerator(renderer).fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.3;
scene.add(new THREE.HemisphereLight(0xffffff, 0x8090a0, 0.45));

const camera = new THREE.PerspectiveCamera(35, 1, 0.002, 5);
scene.add(camera);
const ahead = new THREE.Object3D();
ahead.position.set(0, 0, -1);
camera.add(ahead);
for (const [x, y, z, i] of [[-0.6, 0.8, 0.4, 2.2], [0.8, -0.2, 0.5, 0.5]]) {   // key, fill
  const light = new THREE.DirectionalLight(0xffffff, i);
  light.position.set(x, y, z);
  light.target = ahead;
  camera.add(light);
}
const controls = new OrbitControls(camera, canvas);
controls.enableDamping = true;
controls.minDistance = 0.04;
controls.maxDistance = 1.0;

const draco = new DRACOLoader().setDecoderPath("./three/addons/libs/draco/gltf/");
const loader = new GLTFLoader().setDRACOLoader(draco);

let manifest;
const groups = {};          // name -> THREE.Group (moved by the slider)
const objects = {};         // file -> Promise of its THREE.Object3D (loaded on demand)
let kind = "pi", variant = "plus-rpi0";
let pending = 0;

function setStatus(en, de) {
  status.innerHTML = en ? `<span lang="en">${en}</span><span lang="de">${de}</span>` : "";
}

function group(name) {
  if (!groups[name]) {
    const g = new THREE.Group();
    g.name = name;
    scene.add(g);
    groups[name] = g;
  }
  return groups[name];
}

// A .json file is a glTF document with its buffer embedded (base64): made
// into a GLB in memory, so the loader fetches nothing (for hosts that serve
// no .glb).
async function fromJson(file) {
  const doc = await (await fetch(file)).json();
  const bin = Uint8Array.from(atob(doc.buffers[0].uri.split(",")[1]), (c) => c.charCodeAt(0));
  delete doc.buffers[0].uri;
  const pad = (n) => (n + 3) & ~3;
  const json = new TextEncoder().encode(JSON.stringify(doc));
  const jl = pad(json.length), bl = pad(bin.length);
  const out = new Uint8Array(12 + 8 + jl + 8 + bl);
  const v = new DataView(out.buffer);
  v.setUint32(0, 0x46546c67, true); v.setUint32(4, 2, true); v.setUint32(8, out.length, true);
  v.setUint32(12, jl, true); v.setUint32(16, 0x4e4f534a, true);
  out.fill(0x20, 20, 20 + jl); out.set(json, 20);
  v.setUint32(20 + jl, bl, true); v.setUint32(24 + jl, 0x004e4942, true);
  out.set(bin, 28 + jl);
  return loader.parseAsync(out.buffer, "");
}

async function load(file) {
  pending++;
  setStatus("Loading …", "Lade …");
  try {
    const gltf = file.endsWith(".json") ? await fromJson(file) : await loader.loadAsync(file);
    return gltf.scene;
  } finally {
    if (--pending === 0) setStatus("", "");
  }
}

function place() {
  const t = Number(slider.value);
  const [cx, , cz] = manifest.centre;
  const explode = manifest.kinds[kind].explode;
  for (const [name, g] of Object.entries(groups)) {
    const shift = (manifest.shift && manifest.shift[name]) || 0;
    g.position.set(-cx, shift + t * (explode[name] || 0), -cz);
  }
}

function object(name, file) {
  if (!objects[file]) {
    objects[file] = load(file).then((o) => { o.userData.file = file; group(name).add(o); return o; });
  }
  return objects[file];
}

// Shows the parts of the chosen enclosure (kind) and board (variant), each
// in its group; loads what is missing.
async function show() {
  for (const b of document.querySelectorAll("[data-variant]")) {
    b.setAttribute("aria-pressed", String(b.dataset.variant === variant));
  }
  for (const b of document.querySelectorAll("[data-kind]")) {
    b.setAttribute("aria-pressed", String(b.dataset.kind === kind));
  }
  // the board's files, some per enclosure (the standalone one: no socket J3)
  const { kinds: byKind = {}, ...board } = manifest.variants[variant];
  const want = { ...manifest.kinds[kind].parts, ...board, ...(byKind[kind] ?? {}) };
  for (const c of document.querySelectorAll("#parts input")) {
    c.parentElement.hidden = !(c.dataset.group in want);
  }
  place();
  const shown = { kind, variant };
  await Promise.all(Object.entries(want).map(([name, file]) => object(name, file)));
  if (shown.kind !== kind || shown.variant !== variant) return;      // changed meanwhile
  for (const [name, g] of Object.entries(groups)) {
    for (const o of g.children) o.visible = o.userData.file === want[name];
  }
  place();                                // groups made by this load included
}

function resize() {
  const w = stage.clientWidth, h = stage.clientHeight;
  renderer.setSize(w, h, false);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
}

async function main() {
  manifest = await (await fetch("manifest.json")).json();
  // from the front left, above
  camera.position.set(-0.15, 0.13, 0.19);
  controls.target.set(0, 0.015, 0);
  controls.update();
  await show();
}

slider.addEventListener("input", place);
for (const b of document.querySelectorAll("[data-variant]")) {
  b.addEventListener("click", () => { variant = b.dataset.variant; show().catch(failed); });
}
for (const b of document.querySelectorAll("[data-kind]")) {
  b.addEventListener("click", () => { kind = b.dataset.kind; show().catch(failed); });
}
for (const c of document.querySelectorAll("#parts input")) {
  c.addEventListener("change", () => { group(c.dataset.group).visible = c.checked; });
}
new ResizeObserver(resize).observe(stage);
resize();
renderer.setAnimationLoop(() => { controls.update(); renderer.render(scene, camera); });

function failed(e) {
  console.error(e);
  setStatus(`Could not load the model: ${e.message}`, `Modell konnte nicht geladen werden: ${e.message}`);
}

main().catch(failed);
