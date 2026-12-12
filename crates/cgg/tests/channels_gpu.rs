//! CUDA and HIP kernel launches (`cgg_lang::bridges::gpu`,
//! `frameworks::channels`, protocol `gpu-launch`): a host function that
//! launches or loads a kernel reaches the `__global__` kernel, which the
//! `cuda` or `hip` rule makes an entry.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

type Edges = BTreeSet<(String, String, String, String)>;

/// `(caller, callee, via family, resolver)` of every edge, and the entry
/// node names.
fn run(files: &[(&str, &str)]) -> (Edges, Vec<String>) {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = tmp.path().join("g.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--jobs", "1", "-q", "-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let name = |id: &serde_json::Value| -> String {
        let c = &g["callables"][id.as_str().unwrap()];
        format!(
            "{}::{}",
            g["files"][c["file"].as_str().unwrap_or("")]["path"]
                .as_str()
                .unwrap_or(""),
            c["qualified_name"].as_str().unwrap()
        )
    };
    let edges = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                name(&e["src"]),
                name(&e["dst"]),
                e["via"]["family"].as_str().unwrap_or("").to_string(),
                e["resolver"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let entries = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|c| c["qualified_name"].as_str())
        .filter(|q| q.starts_with("<framework-entry>::"))
        .map(str::to_string)
        .collect();
    (edges, entries)
}

fn launched(e: &Edges, from: &str, to: &str) -> bool {
    e.iter().any(|(s, d, v, r)| {
        s.ends_with(from) && d.ends_with(to) && v == "gpu-launch" && r == "channel"
    })
}

fn launch_count(e: &Edges) -> usize {
    e.iter()
        .filter(|(_, _, v, r)| v == "gpu-launch" && r == "channel")
        .count()
}

#[test]
fn a_chevron_launch_reaches_the_cuda_kernel() {
    let (e, entries) = run(&[(
        "k.cu",
        "__device__ float helper(float v) { return v * 2; }\n\
         __global__ void saxpy(int n, float a, float* x) { x[0] = helper(a); }\n\
         void run(float* x) { saxpy<<<1, 64>>>(4, 2.0f, x); }\n",
    )]);
    assert!(launched(&e, "::run", "::saxpy"), "{e:?}");
    assert!(
        entries
            .iter()
            .any(|n| n.ends_with("lifecycle::cuda::saxpy")),
        "{entries:?}"
    );
    // The kernel still calls its device helper.
    assert!(
        e.iter()
            .any(|(s, d, _, _)| s.ends_with("::saxpy") && d.ends_with("::helper")),
        "{e:?}"
    );
}

#[test]
fn hip_launches_reach_hip_kernels_and_only_hip_claims_them() {
    let (e, entries) = run(&[
        (
            "common.h",
            "#include <hip/hip_runtime.h>\n__device__ float twice(float v) { return v * 2; }\n",
        ),
        (
            "add.hip",
            "#include \"common.h\"\n\
             __global__ void add(float* x) { x[0] = twice(x[0]); }\n\
             template <int N> __global__ void scale(float* x) {}\n\
             #define LAUNCH(K_) hipLaunchKernelGGL(K_, dim3(1), dim3(64), 0, 0, x)\n\
             void go(float* x) { hipLaunchKernelGGL(add, dim3(1), dim3(64), 0, 0, x); }\n\
             void go_t(float* x) { hipLaunchKernelGGL((scale<4>), dim3(1), dim3(64), 0, 0, x); }\n\
             void go_m(float* x) { LAUNCH(add); }\n",
        ),
    ]);
    assert!(launched(&e, "::go", "::add"), "{e:?}");
    assert!(launched(&e, "::go_t", "::scale"), "{e:?}");
    assert!(launched(&e, "::go_m", "::add"), "{e:?}");
    assert!(
        entries.iter().any(|n| n.ends_with("lifecycle::hip::add")),
        "{entries:?}"
    );
    assert!(
        !entries.iter().any(|n| n.contains("::cuda::")),
        "a HIP kernel is HIP's alone: {entries:?}"
    );
}

#[test]
fn a_kernel_loaded_by_name_is_reached_from_host_c_code() {
    let (e, _) = run(&[
        (
            "kernels.cu",
            "extern \"C\" __global__ void vec_add(float* a) {}\n\
             __global__ void mangled(float* a) {}\n",
        ),
        (
            "host.c",
            "#include <cuda.h>\n\
             void load(CUmodule m) {\n  CUfunction f;\n  cuModuleGetFunction(&f, m, \"vec_add\");\n}\n\
             void load_mangled(CUmodule m) { CUfunction f; cuModuleGetFunction(&f, m, \"_Z7mangledPf\"); }\n",
        ),
    ]);
    assert!(launched(&e, "::load", "::vec_add"), "{e:?}");
    assert!(launched(&e, "::load_mangled", "::mangled"), "{e:?}");
    // A name loaded from runtime-compiled source names no kernel in another
    // directory.
    let (e, _) = run(&[
        ("saxpy/k.hip", "__global__ void saxpy_kernel(float* x) {}\n"),
        (
            "rtc/main.hip",
            "static const char* src = \"extern \\\"C\\\" __global__ void saxpy_kernel(float* x) {}\";\n\
             void go(hipModule_t m) { hipFunction_t f; hipModuleGetFunction(&f, m, \"saxpy_kernel\"); }\n",
        ),
    ]);
    assert_eq!(launch_count(&e), 0, "{e:?}");
}

#[test]
fn cooperative_and_runtime_api_launches_strip_the_cast() {
    let (e, _) = run(&[(
        "k.cu",
        "namespace ns { __global__ void reduce(float* x) {} }\n\
         void run(void** args) {\n\
           cudaLaunchCooperativeKernel((void *)ns::reduce, 1, 64, args);\n\
         }\n\
         void run2(void** args) { cudaLaunchKernel(reinterpret_cast<const void*>(&ns::reduce), 1, 64, args, 0, 0); }\n",
    )]);
    assert!(launched(&e, "::run", "::reduce"), "{e:?}");
    assert!(launched(&e, "::run2", "::reduce"), "{e:?}");
}

#[test]
fn copies_of_a_kernel_narrow_to_the_nearest_and_plain_functions_are_never_launched() {
    let sample = |dir: &str| {
        (
            format!("{dir}/k.cu"),
            "__global__ void saxpy(float* x) {}\nvoid run(float* x) { saxpy<<<1, 1>>>(x); }\n"
                .to_string(),
        )
    };
    let (a, b) = (sample("samples/a"), sample("samples/b"));
    let (e, _) = run(&[
        (&a.0, &a.1),
        (&b.0, &b.1),
        // A host function named like a launched kernel is not a kernel.
        ("other/host.cpp", "void blur(float* x) {}\n"),
        ("other/k.cu", "void go(float* x) { blur<<<1, 1>>>(x); }\n"),
        // A launch of the file's own non-`__global__` function never
        // reaches a same-named kernel elsewhere.
        (
            "tile/t.cu",
            "__device__ void saxpy(float* x) {}\nvoid run_t(float* x) { saxpy<<<1, 1>>>(x); }\n",
        ),
        // A CUDA Tile kernel is a kernel.
        (
            "tile2/t.cu",
            "__tile_global__ void tadd(float* x) {}\nvoid run_t2(float* x) { tadd<<<1, 1>>>(x); }\n",
        ),
    ]);
    assert!(
        launched(&e, "tile2/t.cu::run_t2", "tile2/t.cu::tadd"),
        "{e:?}"
    );
    assert_eq!(launch_count(&e), 3, "{e:?}");
    assert!(launched(&e, "samples/a/k.cu::run", "samples/a/k.cu::saxpy"));
    assert!(launched(&e, "samples/b/k.cu::run", "samples/b/k.cu::saxpy"));
}

#[test]
fn host_callbacks_handed_to_a_stream_are_entries() {
    let (_, entries) = run(&[
        (
            "cb.cu",
            "void CUDART_CB on_done(void* data) {}\n\
             void run(cudaStream_t s) { cudaLaunchHostFunc(s, on_done, nullptr); }\n",
        ),
        (
            "cb.c",
            "#include <hip/hip_runtime_api.h>\n\
             static void finished(hipStream_t s, hipError_t e, void* d) {}\n\
             void go(hipStream_t s) { hipStreamAddCallback(s, finished, 0, 0); }\n",
        ),
    ]);
    assert!(
        entries
            .iter()
            .any(|n| n.contains("cuda-host-callback") && n.ends_with("on_done")),
        "{entries:?}"
    );
    assert!(
        entries
            .iter()
            .any(|n| n.contains("hip-host-callback") && n.ends_with("finished")),
        "{entries:?}"
    );
}

#[test]
fn a_launcher_in_a_shared_header_launches_what_its_callers_pass() {
    let (e, _) = run(&[
        (
            "common.cuh",
            "template <typename Kernel, typename... Args>\n\
             static __inline__ void kernel_launch(Kernel kernel, dim3 g, Args&&... args) {\n\
               kernel<<<g, 64>>>(args...);\n\
             }\n",
        ),
        (
            "ops.cu",
            "#include \"common.cuh\"\n\
             template <int N> __global__ void scale_k(float* x) {}\n\
             __global__ void other_k(float* x) {}\n\
             void scale(float* x) { kernel_launch(scale_k<4>, dim3(1), x); }\n\
             // A call through a function that launches nothing links nothing.\n\
             void plain_launch_logger(void (*f)(float*), int n) {}\n\
             void log() { plain_launch_logger(other_k, 3); }\n",
        ),
        (
            "macros.cu",
            "__global__ void cache_k(float* x) {}\n\
             #define CALL_CACHE(T)                 \\\n\
               cache_k                             \\\n\
                 <<<1, 64, 0, 0>>>(x)\n\
             void store(float* x) { CALL_CACHE(float); }\n\
             void pick(float* x, bool b) { auto kernel = b ? cache_k : cache_k; kernel<<<1, 1>>>(x); }\n",
        ),
    ]);
    assert!(launched(&e, "::scale", "::scale_k"), "{e:?}");
    assert!(!launched(&e, "::log", "::other_k"), "{e:?}");
    assert!(!launched(&e, "::kernel_launch", "::scale_k"), "{e:?}");
    assert!(launched(&e, "::store", "::cache_k"), "{e:?}");
    assert!(launched(&e, "::pick", "::cache_k"), "{e:?}");
}

/// CUDA's sample layout: each program's host `.cpp` declares the
/// `extern "C"` wrapper its own `_kernel.cu` defines, and several
/// programs define a wrapper of the same name with their own parameters,
/// so each prototype merges into the body of its signature. The call
/// reaches the body beside it, and a caller whose declaration matches a
/// body only in another program's directory binds nothing. Before 0.18.0
/// read `.cu` files, these calls bound the prototype; once the bodies
/// were read, they were refused as candidates in other files. The same
/// holds in C.
#[test]
fn a_declared_wrapper_reaches_the_body_compiled_beside_it() {
    let (e, _) = run(&[
        (
            "box/box.cpp",
            "extern \"C\" void initTexture(int w, int h);\nvoid initCuda() { initTexture(1, 2); }\n",
        ),
        (
            "box/box_kernel.cu",
            "extern \"C\" void initTexture(int w, int h) { (void)w; (void)h; }\n",
        ),
        (
            "bicubic/bicubic.cpp",
            "extern \"C\" void initTexture(int w);\nvoid load() { initTexture(2); }\n",
        ),
        (
            "bicubic/bicubic_cuda.cu",
            "extern \"C\" void initTexture(int w) { (void)w; }\n",
        ),
        // A host whose declaration matches no body (`void *` against the
        // kernel's `unsigned *`) keeps its prototype: a fourth copy of the
        // name, which used to leave every other host's call refused.
        (
            "bilateral/bilateral.cpp",
            "extern \"C\" void initTexture(int w, int h, void *p);\nvoid setup() { initTexture(5, 6, 0); }\n",
        ),
        (
            "bilateral/bilateral_kernel.cu",
            "extern \"C\" void initTexture(int w, int h, unsigned *p) { (void)w; (void)h; (void)p; }\n",
        ),
        (
            "lonely/lonely.cpp",
            "extern \"C\" void initTexture(int w, int h);\nvoid alone() { initTexture(3, 4); }\n",
        ),
        (
            "a/main.c",
            "int step(int);\nint run(void) { return step(1); }\n",
        ),
        ("a/step.c", "int step(int x) { return x; }\n"),
        (
            "b/main.c",
            "long step(long);\nlong go(void) { return step(2); }\n",
        ),
        ("b/step.c", "long step(long x) { return x + 1; }\n"),
    ]);
    let calls = |from: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, _, _, _)| s.ends_with(from))
            .map(|(_, d, _, _)| {
                d.rsplit_once("/").map_or(d.clone(), |(dir, f)| {
                    format!("{}/{f}", dir.rsplit('/').next().unwrap_or(""))
                })
            })
            .collect()
    };
    assert_eq!(
        calls("box.cpp::initCuda"),
        ["box/box_kernel.cu::initTexture"],
        "{e:?}"
    );
    assert_eq!(
        calls("bicubic.cpp::load"),
        ["bicubic/bicubic_cuda.cu::initTexture"],
        "{e:?}"
    );
    assert!(calls("lonely.cpp::alone").is_empty(), "{e:?}");
    assert_eq!(
        calls("bilateral.cpp::setup"),
        ["bilateral/bilateral.cpp::initTexture"],
        "{e:?}"
    );
    assert_eq!(calls("a/main.c::run"), ["a/step.c::step"], "{e:?}");
    assert_eq!(calls("b/main.c::go"), ["b/step.c::step"], "{e:?}");
}

/// A function-like macro whose replacement ends in `;` is a definition,
/// not a prototype: the call keeps the header's macro and never moves to
/// a same-named function in a file beside the caller.
#[test]
fn a_macro_ending_in_a_semicolon_is_not_a_prototype() {
    let (e, _) = run(&[
        ("third/compat.h", "#define CAPTURE(x) DOCTEST_CAPTURE(x);\n"),
        (
            "src/a.cpp",
            "#include \"../third/compat.h\"\nvoid check(int v) { CAPTURE(v); }\n",
        ),
        ("src/b.cpp", "void CAPTURE(int v) { (void)v; }\n"),
    ]);
    let to: Vec<&String> = e
        .iter()
        .filter(|(s, _, _, _)| s.ends_with("a.cpp::check"))
        .map(|(_, d, _, _)| d)
        .collect();
    assert!(
        !to.is_empty() && to.iter().all(|d| d.ends_with("third/compat.h::CAPTURE")),
        "{e:?}"
    );
}
