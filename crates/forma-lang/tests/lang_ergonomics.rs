//! Language ergonomics: macros as pipe steps, lists, math helpers, comparisons, lazy `if`, `about=`.
use forma_core::Scene;
use forma_lang::{eval_script, Dialect};

fn run(src: &str) -> Scene {
    let mut s = Scene::new();
    if let Err(e) = eval_script(&mut s, Dialect::Pipe, src) {
        panic!("script failed: {e}\n{src}");
    }
    s
}

fn err(src: &str) -> String {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, src).expect_err("script should fail")
}

fn scalar(s: &Scene, name: &str) -> f64 {
    s.observe(0.0, None);
    s.get_scalar(name).unwrap_or_else(|| panic!("no scalar '{name}'"))
}

fn bbox(s: &Scene, part: &str) -> ([f64; 3], [f64; 3]) {
    let bb = s.get_part(part).expect("test setup").aabb();
    (bb.min.to_array(), bb.max.to_array())
}

fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
}

#[test]
fn macros_work_as_pipe_steps() {
    let s = run(
        "def lift(m, dz=1) = m | move(0, 0, dz)\n\
         def chamfered(m, w=0.05) = m | bevel(vertical, w)\n\
         a = box(1, 1, 1) | lift(2) | chamfered()\n",
    );
    let (lo, hi) = bbox(&s, "a");
    assert!(close(lo, [-0.5, -0.5, 1.5]) && close(hi, [0.5, 0.5, 2.5]), "{lo:?} {hi:?}");
    assert!(s.get_part("a").unwrap().faces.len() > 6, "bevel ran inside the macro");
    let e = err("def n(m) = 3\na = box(1, 1, 1) | n()\n");
    assert!(e.contains("must return a mesh"), "{e}");
}

#[test]
fn lists_concatenate_index_and_measure() {
    let s = run(
        "pts = [(0, 0), (1, 0)] + [(1, 1), (0, 1)]\n\
         n = len(pts)\n\
         last_y = pts[-1][1]\n\
         first_x = pts[0][0]\n\
         slab = extrude2d(pts, 0, 0.2)\n",
    );
    assert_eq!(scalar(&s, "n"), 4.0);
    assert_eq!(scalar(&s, "last_y"), 1.0);
    assert_eq!(scalar(&s, "first_x"), 0.0);
    assert!(s.get_part("slab").is_ok());
    assert!(err("xs = [1, 2]\ny = xs[2]\n").contains("index 2 out of range for a list of 2"));
    assert!(err("x = 3\ny = x[0]\n").contains("only lists and tuples can be indexed"));
}

#[test]
fn math_helpers() {
    let s = run(
        "a = min(3, 1, 2)\nb = max([4, 9, 2])\nc = clamp(5, 0, 2)\nd = floor(2.7)\ne = ceil(2.2)\n\
         f = round(2.5)\ng = mod(-1, 4)\nh = pow(2, 10)\ni = lerp(10, 20, 0.25)\n",
    );
    for (k, v) in [("a", 1.0), ("b", 9.0), ("c", 2.0), ("d", 2.0), ("e", 3.0), ("f", 3.0), ("g", 3.0), ("h", 1024.0), ("i", 12.5)] {
        assert_eq!(scalar(&s, k), v, "{k}");
    }
    assert!(err("x = mod(1, 0)\n").contains("modulo by zero"));
    assert!(err("x = clamp(1, 3, 2)\n").contains("must be <="));
}

#[test]
fn user_macros_may_still_use_the_new_helper_names() {
    // Scripts written before these helpers existed keep their own definitions.
    let s = run("def clamp(x, lo, hi) = 42\nv = clamp(1, 2, 3)\n");
    assert_eq!(scalar(&s, "v"), 42.0);
}

#[test]
fn comparisons_logic_and_lazy_if() {
    let s = run(
        "big = 5 > 3\nsmall = if(2 >= 3, 10, 20)\nboth = if(1 < 2 and not (3 == 4), 1, 0)\n\
         either = if(1 > 2 or \"a\" != \"b\", 1, 0)\nyes = if(true, 7, undefined_name)\n",
    );
    assert_eq!(scalar(&s, "small"), 20.0);
    assert_eq!(scalar(&s, "both"), 1.0);
    assert_eq!(scalar(&s, "either"), 1.0);
    assert_eq!(scalar(&s, "yes"), 7.0, "the untaken branch is never evaluated");
    assert!(err("x = 1 < 2 < 3\n").contains("chained comparisons"));
    assert!(err("x = if(1, 2)\n").contains("if(cond, then, else)"));
}

#[test]
fn recursive_macros_terminate_with_lazy_if() {
    let s = run(
        "def stack(n, h=0.2) = if(n <= 1, box(1, 1, h, z0=0), stack(n - 1, h) | add(box(1 - n * 0.1, 1 - n * 0.1, h, z0=(n - 1) * h)))\n\
         tower = stack(5)\n",
    );
    let (_, hi) = bbox(&s, "tower");
    assert!((hi[2] - 1.0).abs() < 1e-9, "five 0.2-tall tiers: top at z=1 (got {})", hi[2]);
    assert!(err("def inf(n) = inf(n + 1)\nx = inf(0)\n").contains("depth exceeds limit"));
}

#[test]
fn rot_and_scale_about_a_pivot() {
    let s = run(
        "door = box(1, 0.1, 2, z0=0) | move(0.5, 0, 0) | rot(0, 0, 90, about=(0, 0, 0))\n\
         block = box(2, 2, 2, z0=0) | move(5, 0, 0) | scale(0.5, about=\"base\")\n\
         spin = box(2, 1, 1) | move(5, 5, 0) | rot(0, 0, 90, about=\"center\")\n",
    );
    let (lo, hi) = bbox(&s, "door");
    assert!(close(lo, [-0.05, 0.0, 0.0]) && close(hi, [0.05, 1.0, 2.0]), "hinged about the origin: {lo:?} {hi:?}");
    let (lo, hi) = bbox(&s, "block");
    assert!(close(lo, [4.5, -0.5, 0.0]) && close(hi, [5.5, 0.5, 1.0]), "scaled about its base: {lo:?} {hi:?}");
    let (lo, hi) = bbox(&s, "spin");
    assert!(close(lo, [4.5, 4.0, -0.5]) && close(hi, [5.5, 6.0, 0.5]), "rotated in place: {lo:?} {hi:?}");
    assert!(err("a = box(1, 1, 1) | rot(0, 0, 9, about=\"top\")\n").contains("about"));
}

#[test]
fn keyword_args_and_assignment_still_parse_next_to_eq_eq() {
    let s = run("flag = 2 == 2\nb = box(sx=1, sy=2, sz=if(flag, 3, 4))\n");
    let (_, hi) = bbox(&s, "b");
    assert!((hi[2] - 1.5).abs() < 1e-9);
}
