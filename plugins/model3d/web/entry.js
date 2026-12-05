import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { RoomEnvironment } from "three/examples/jsm/environments/RoomEnvironment.js";
import { GLTFLoader } from "three/examples/jsm/loaders/GLTFLoader.js";
import { OBJLoader } from "three/examples/jsm/loaders/OBJLoader.js";
import { MTLLoader } from "three/examples/jsm/loaders/MTLLoader.js";
import { STLLoader } from "three/examples/jsm/loaders/STLLoader.js";
import { PLYLoader } from "three/examples/jsm/loaders/PLYLoader.js";
import { ThreeMFLoader } from "three/examples/jsm/loaders/3MFLoader.js";
import { FBXLoader } from "three/examples/jsm/loaders/FBXLoader.js";
import { ColladaLoader } from "three/examples/jsm/loaders/ColladaLoader.js";

function initViewer(cfg) {
  const container = document.getElementById("viewport");
  const statusEl = document.getElementById("status");
  const hudEl = document.getElementById("hud");
  const animEl = document.getElementById("anim-pill");
  const errEl = document.getElementById("err");

  const setStatus = (msg) => {
    if (statusEl) statusEl.textContent = msg;
  };
  const showError = (msg) => {
    if (statusEl) statusEl.style.display = "none";
    if (errEl) {
      errEl.textContent = msg;
      errEl.style.display = "block";
    }
    if (window.__glimpseSignalReady) window.__glimpseSignalReady();
  };

  let renderer;
  try {
    renderer = new THREE.WebGLRenderer({ antialias: true, alpha: false, powerPreference: "high-performance" });
  } catch (e) {
    showError("WebGL is unavailable: " + (e && e.message ? e.message : String(e)));
    return;
  }

  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
  renderer.setSize(container.clientWidth || window.innerWidth, container.clientHeight || window.innerHeight);
  renderer.outputColorSpace = THREE.SRGBColorSpace;
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.05;
  container.appendChild(renderer.domElement);

  const scene = new THREE.Scene();
  scene.background = new THREE.Color(cfg.darkMode ? 0x16171b : 0xf2f4f8);

  const pmrem = new THREE.PMREMGenerator(renderer);
  scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;

  const hemi = new THREE.HemisphereLight(0xffffff, cfg.darkMode ? 0x2a2d36 : 0xb8c0cc, 0.9);
  scene.add(hemi);
  const keyLight = new THREE.DirectionalLight(0xffffff, 1.35);
  keyLight.position.set(5, 9, 7);
  scene.add(keyLight);
  const rimLight = new THREE.DirectionalLight(0xa5c8ff, 0.55);
  rimLight.position.set(-6, 4, -6);
  scene.add(rimLight);

  const camera = new THREE.PerspectiveCamera(
    45,
    (container.clientWidth || 800) / Math.max(1, container.clientHeight || 600),
    0.01,
    10000
  );
  camera.position.set(2.5, 1.8, 3.2);

  const controls = new OrbitControls(camera, renderer.domElement);
  controls.enableDamping = true;
  controls.dampingFactor = 0.07;
  controls.autoRotate = false;
  controls.autoRotateSpeed = 1.8;

  const grid = new THREE.GridHelper(
    10,
    20,
    cfg.darkMode ? 0x3b4252 : 0x9aa4b2,
    cfg.darkMode ? 0x262932 : 0xd5dce6
  );
  scene.add(grid);

  let rootGroup = null;
  let wireframe = false;
  let mixer = null;
  let clips = [];
  let activeClipIdx = 0;
  let playing = true;
  let initialCamPos = new THREE.Vector3(2.5, 1.8, 3.2);
  let initialTarget = new THREE.Vector3(0, 0, 0);

  const defaultMat = new THREE.MeshStandardMaterial({
    color: cfg.darkMode ? 0xb4c2d9 : 0x62738c,
    roughness: 0.48,
    metalness: 0.12,
    side: THREE.DoubleSide,
  });

  function frameObject(obj) {
    if (rootGroup) scene.remove(rootGroup);
    rootGroup = new THREE.Group();
    rootGroup.add(obj);
    scene.add(rootGroup);

    const box = new THREE.Box3().setFromObject(rootGroup);
    if (!box.isEmpty()) {
      const size = box.getSize(new THREE.Vector3());
      const center = box.getCenter(new THREE.Vector3());
      const maxDim = Math.max(size.x, size.y, size.z, 0.0001);
      const scale = 2.4 / maxDim;
      obj.scale.multiplyScalar(scale);

      const scaledBox = new THREE.Box3().setFromObject(rootGroup);
      const scaledCenter = scaledBox.getCenter(new THREE.Vector3());
      obj.position.x -= scaledCenter.x;
      obj.position.z -= scaledCenter.z;
      obj.position.y -= scaledBox.min.y;

      const finalBox = new THREE.Box3().setFromObject(rootGroup);
      const finalCenter = finalBox.getCenter(new THREE.Vector3());
      const radius = finalBox.getBoundingSphere(new THREE.Sphere()).radius || 1.2;

      initialTarget.copy(finalCenter);
      initialCamPos.set(
        finalCenter.x + radius * 1.65,
        finalCenter.y + radius * 1.05,
        finalCenter.z + radius * 1.9
      );
      camera.near = Math.max(0.005, radius / 200);
      camera.far = Math.max(500, radius * 120);
      camera.updateProjectionMatrix();
      resetCamera();
    }

    let meshes = 0;
    let tris = 0;
    rootGroup.traverse((n) => {
      if (n.isMesh && n.geometry) {
        meshes++;
        const idx = n.geometry.index;
        const pos = n.geometry.attributes && n.geometry.attributes.position;
        if (idx) tris += Math.floor(idx.count / 3);
        else if (pos) tris += Math.floor(pos.count / 3);
      }
    });
    if (hudEl) {
      hudEl.textContent = `${cfg.ext.toUpperCase()} · ${meshes} meshes · ${tris.toLocaleString()} tris`;
    }
    if (statusEl) statusEl.style.display = "none";
  }

  function setupAnimations(obj, animClips) {
    if (!animClips || !animClips.length) return;
    clips = animClips;
    mixer = new THREE.AnimationMixer(obj);
    activeClipIdx = 0;
    playing = true;
    playClip(0);
  }

  function playClip(idx) {
    if (!mixer || !clips.length) return;
    mixer.stopAllAction();
    activeClipIdx = idx % clips.length;
    const clip = clips[activeClipIdx];
    const action = mixer.clipAction(clip);
    action.reset().play();
    action.paused = !playing;
    if (animEl) {
      animEl.style.display = "inline-block";
      animEl.textContent = `▶ ${clip.name || "Clip " + (activeClipIdx + 1)} (${activeClipIdx + 1}/${clips.length})`;
    }
  }

  function resetCamera() {
    camera.position.copy(initialCamPos);
    controls.target.copy(initialTarget);
    controls.update();
  }

  function toggleWireframe() {
    wireframe = !wireframe;
    if (!rootGroup) return;
    rootGroup.traverse((n) => {
      if (n.isMesh && n.material) {
        const mats = Array.isArray(n.material) ? n.material : [n.material];
        for (const m of mats) {
          if ("wireframe" in m) m.wireframe = wireframe;
        }
      }
    });
  }

  function toggleGrid() {
    grid.visible = !grid.visible;
  }

  function toggleAutoRotate() {
    controls.autoRotate = !controls.autoRotate;
  }

  function togglePlay() {
    if (!mixer || !clips.length) return;
    playing = !playing;
    mixer.timeScale = playing ? 1 : 0;
  }

  function nextClip() {
    if (!clips.length) return;
    playClip((activeClipIdx + 1) % clips.length);
  }

  // Configure sibling resource resolution via glimpse-local://.../sibling/
  const manager = new THREE.LoadingManager();
  const baseUrl = window.__GLIMPSE_BASE_URL__ || "";
  const targetUrl = window.__GLIMPSE_TARGET_URL__ || "";
  if (baseUrl) {
    manager.setURLModifier((url) => {
      if (!url || url === targetUrl || /^(https?:|data:|blob:|glimpse-local:)/i.test(url)) {
        return url;
      }
      const clean = url.replace(/^\.?\//, "");
      return baseUrl + clean;
    });
  }

  const ext = (cfg.ext || "").toLowerCase();
  const onErr = (err) => showError("Failed to load 3D model: " + (err && err.message ? err.message : String(err)));

  if (!targetUrl) {
    showError("Missing target URL for 3D stream");
  } else if (ext === "glb" || ext === "gltf" || ext === "vrm") {
    const loader = new GLTFLoader(manager);
    loader.load(
      targetUrl,
      (gltf) => {
        frameObject(gltf.scene);
        setupAnimations(gltf.scene, gltf.animations);
      },
      undefined,
      onErr
    );
  } else if (ext === "stl") {
    new STLLoader(manager).load(
      targetUrl,
      (geo) => {
        geo.computeVertexNormals();
        frameObject(new THREE.Mesh(geo, defaultMat.clone()));
      },
      undefined,
      onErr
    );
  } else if (ext === "ply") {
    new PLYLoader(manager).load(
      targetUrl,
      (geo) => {
        geo.computeVertexNormals();
        const hasColors = Boolean(geo.attributes.color);
        if (geo.index || (geo.attributes.position && geo.attributes.position.count >= 3)) {
          const mat = defaultMat.clone();
          if (hasColors) {
            mat.vertexColors = true;
            mat.color.setHex(0xffffff);
          }
          frameObject(new THREE.Mesh(geo, mat));
        } else {
          const pmat = new THREE.PointsMaterial({ size: 0.02, vertexColors: hasColors, color: 0x5a8dee });
          frameObject(new THREE.Points(geo, pmat));
        }
      },
      undefined,
      onErr
    );
  } else if (ext === "obj") {
    const loadObj = (materials) => {
      const objLoader = new OBJLoader(manager);
      if (materials) objLoader.setMaterials(materials);
      objLoader.load(
        targetUrl,
        (obj) => {
          obj.traverse((n) => {
            if (n.isMesh && !n.material) n.material = defaultMat.clone();
          });
          frameObject(obj);
        },
        undefined,
        onErr
      );
    };
    if (cfg.mtlName && baseUrl) {
      const mtlLoader = new MTLLoader(manager);
      mtlLoader.setResourcePath(baseUrl);
      mtlLoader.load(
        baseUrl + cfg.mtlName,
        (mats) => {
          mats.preload();
          loadObj(mats);
        },
        undefined,
        () => loadObj(null)
      );
    } else {
      loadObj(null);
    }
  } else if (ext === "3mf") {
    new ThreeMFLoader(manager).load(targetUrl, (obj) => frameObject(obj), undefined, onErr);
  } else if (ext === "fbx") {
    new FBXLoader(manager).load(
      targetUrl,
      (obj) => {
        frameObject(obj);
        setupAnimations(obj, obj.animations);
      },
      undefined,
      onErr
    );
  } else if (ext === "dae") {
    new ColladaLoader(manager).load(
      targetUrl,
      (collada) => {
        frameObject(collada.scene);
        setupAnimations(collada.scene, collada.scene.animations);
      },
      undefined,
      onErr
    );
  } else {
    showError("Unsupported 3D WebGL format: ." + ext);
  }

  window.addEventListener("resize", () => {
    const w = container.clientWidth || window.innerWidth;
    const h = Math.max(1, container.clientHeight || window.innerHeight);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    renderer.setSize(w, h);
  });

  window.addEventListener("keydown", (e) => {
    if (e.key === "w" || e.key === "W") toggleWireframe();
    else if (e.key === "g" || e.key === "G") toggleGrid();
    else if (e.key === "r" || e.key === "R") resetCamera();
    else if (e.code === "Space") {
      e.preventDefault();
      togglePlay();
    }
  });

  const clock = new THREE.Clock();
  let signaled = false;
  function animate() {
    requestAnimationFrame(animate);
    const dt = clock.getDelta();
    if (mixer) mixer.update(dt);
    controls.update();
    renderer.render(scene, camera);
    if (!signaled) {
      signaled = true;
      if (window.__glimpseSignalReady) window.__glimpseSignalReady();
    }
  }
  animate();
  setStatus("Loading 3D scene…");

  window.__glimpse3d = {
    toggleWireframe,
    toggleGrid,
    resetCamera,
    toggleAutoRotate,
    togglePlay,
    nextClip,
  };
}

window.__glimpseInit3d = initViewer;
