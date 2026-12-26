import {
  ACESFilmicToneMapping, DirectionalLight, HemisphereLight, LoadingManager, Mesh, MeshStandardMaterial,
  PerspectiveCamera, PMREMGenerator, Scene, Sphere, Texture, TextureLoader, WebGLRenderer,
  type Object3D, type SkinnedMesh,
} from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { RoomEnvironment } from "three/addons/environments/RoomEnvironment.js";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { OBJLoader } from "three/addons/loaders/OBJLoader.js";
import { STLLoader } from "three/addons/loaders/STLLoader.js";

class ModelError extends Error {
  name = "ModelError";
}

async function readModel(data: ArrayBuffer, format: string): Promise<Object3D> {
  if (format === "obj") return new OBJLoader().parse(new TextDecoder().decode(data));
  if (format === "stl") {
    // A truncated binary STL must not allocate arrays from its untrusted triangle count.
    const count = new DataView(data).getUint32(80, true);
    if (84 + 50 * count !== data.byteLength && !/^.{0,4}solid/s.test(new TextDecoder().decode(data.slice(0, 10)))) {
      throw new ModelError("This STL file is incomplete.");
    }
    const geometry = new STLLoader().parse(data);
    return new Mesh(geometry, new MeshStandardMaterial({ vertexColors: geometry.hasAttribute("color") }));
  }

  // A reply can refer to one file. A model cannot request other files or websites on its behalf.
  const external = new ModelError("This model needs other files. Export a GLB with its textures embedded.");
  const manager = new LoadingManager().setURLModifier((url) => {
    if (!/^(data|blob):/i.test(url)) throw external;
    return url;
  });
  const loader = new GLTFLoader(manager);
  loader.register((parser) => {
    const { buffers = [], images = [] } = parser.json;
    for (const entry of [...buffers, ...images]) {
      if (entry.uri !== undefined && !/^data:/i.test(entry.uri)) throw external;
    }
    // The app allows data and blob images, but fetch is restricted to the daemon.
    parser.textureLoader = new TextureLoader(manager);
    const binary = parser.loadBuffer.bind(parser);
    parser.loadBuffer = async (index) => {
      const uri = buffers[index].uri;
      if (uri === undefined) return binary(index);
      const bytes = atob(uri.slice(uri.indexOf(",") + 1));
      return Uint8Array.from(bytes, (c) => c.charCodeAt(0)).buffer;
    };
    return { name: "EmbeddedResources" };
  });
  return (await loader.parseAsync(data, "")).scene;
}

function disposeModel(model: Object3D) {
  model.traverse((node) => {
    const mesh = node as SkinnedMesh;
    mesh.geometry?.dispose();
    mesh.skeleton?.dispose();
    if (!mesh.material) return;
    for (const material of Array.isArray(mesh.material) ? mesh.material : [mesh.material]) {
      for (const value of Object.values(material)) if (value instanceof Texture) value.dispose();
      material.dispose();
    }
  });
}

export type ModelView = Awaited<ReturnType<typeof openModel>>;

export async function openModel(canvas: HTMLCanvasElement, url: string, format: string, signal: AbortSignal) {
  const response = await fetch(url, { signal, cache: "no-store" });
  if (response.status === 413) throw new ModelError("This model exceeds the 80 MB preview limit.");
  if (!response.ok) throw new ModelError("Couldn’t open the model file.");
  const model = await readModel(await response.arrayBuffer(), format);
  // Fit the meshes themselves. The corners of a bounding box leave round objects looking tiny.
  model.updateMatrixWorld(true);
  const bounds = new Sphere();
  const part = new Sphere();
  const measured = new Set<Mesh["geometry"] | SkinnedMesh>();
  model.traverse((object) => {
    const mesh = object as Mesh;
    if (!mesh.geometry) return;
    const source = "computeBoundingSphere" in mesh ? mesh as SkinnedMesh : mesh.geometry;
    // glTF often supplies a sphere estimated from just the box corners.
    if (!measured.has(source)) {
      source.computeBoundingSphere();
      measured.add(source);
    }
    if (source.boundingSphere) bounds.union(part.copy(source.boundingSphere).applyMatrix4(mesh.matrixWorld));
  });
  const { center, radius } = bounds;
  if (signal.aborted || !Number.isFinite(radius) || radius <= 0) {
    disposeModel(model);
    throw new ModelError("This file has no visible geometry.");
  }

  const gl = canvas.getContext("webgl2", { alpha: true, antialias: true });
  if (!gl) {
    disposeModel(model);
    throw new ModelError("3D preview needs WebGL 2 on this device.");
  }
  const renderer = new WebGLRenderer({ canvas, context: gl, alpha: true, antialias: true });
  renderer.toneMapping = ACESFilmicToneMapping;
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  const scene = new Scene();
  const light = new DirectionalLight(0xffffff, 2);
  light.position.set(3, 5, 4);
  scene.add(model, light, new HemisphereLight(0xffffff, 0xbfc9de, 0.55));
  // Metallic surfaces need something to reflect, even with the background transparent.
  const studio = new RoomEnvironment();
  const generator = new PMREMGenerator(renderer);
  const reflection = generator.fromScene(studio);
  studio.dispose();
  generator.dispose();
  scene.environment = reflection.texture;
  scene.environmentIntensity = 0.48;

  const camera = new PerspectiveCamera(36, 1, radius / 100, radius * 50);
  camera.position.set(0.6, 0.35, 1).setLength(radius * 3.8).add(center);
  const controls = new OrbitControls(camera, canvas);
  controls.target.copy(center);
  controls.minDistance = radius * 0.15;
  controls.maxDistance = radius * 20;
  controls.enablePan = false;
  controls.update();
  controls.saveState();

  // Leave normal wheel events to the thread. A trackpad pinch arrives as Ctrl + wheel.
  const scroll = (event: WheelEvent) => {
    if (!event.ctrlKey) event.stopImmediatePropagation();
  };
  canvas.addEventListener("wheel", scroll, { capture: true, passive: true });
  const draw = () => renderer.render(scene, camera);
  controls.addEventListener("change", draw);
  const resize = () => {
    const { clientWidth: width, clientHeight: height } = canvas;
    if (!width || !height) return;
    renderer.setSize(width, height, false);
    camera.aspect = width / height;
    camera.fov = 2 * Math.atan(Math.tan(Math.PI / 10) / Math.min(1, camera.aspect)) * 180 / Math.PI;
    camera.updateProjectionMatrix();
    draw();
  };
  const observer = new ResizeObserver(resize);
  observer.observe(canvas);
  resize();

  const zoomIn = () => controls.dollyIn(0.8);
  const zoomOut = () => controls.dollyOut(0.8);
  const reset = () => controls.reset();
  const keys: Record<string, () => void> = {
    ArrowLeft: () => controls.rotateLeft(0.2), ArrowRight: () => controls.rotateLeft(-0.2),
    ArrowUp: () => controls.rotateUp(0.2), ArrowDown: () => controls.rotateUp(-0.2),
    "+": zoomIn, "=": zoomIn, "-": zoomOut, Home: reset,
  };
  return {
    zoomIn, zoomOut, reset, keys,
    dispose() {
      observer.disconnect();
      canvas.removeEventListener("wheel", scroll, true);
      controls.dispose();
      disposeModel(model);
      reflection.dispose();
      renderer.dispose();
      renderer.forceContextLoss();
    },
  };
}
