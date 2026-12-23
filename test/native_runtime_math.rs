//! Accuracy tests of the pure-FOL runtime's elementary functions, and a check
//! that its generated tables are current.
//!
//! Every function is compared with the standard library by distance in units in the
//! last place, with exact integer powers, and with results of a 113-bit
//! reference at arguments the system library rounds the other way.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::ffi::{c_char, c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../lang/execution/fol-runtime-fol/tools/tables.rs"]
mod tables;

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

type One = extern "C" fn(f64) -> f64;
type Two = extern "C" fn(f64, f64) -> f64;

type NamedOne = (&'static str, fn(f64) -> f64);
type NamedTwo = (&'static str, fn(f64, f64) -> f64);

/// The functions of one argument with their standard counterparts.
const ONE: &[NamedOne] = &[
    ("exp", f64::exp),
    ("ln", f64::ln),
    ("log2", f64::log2),
    ("log10", f64::log10),
    ("sin", f64::sin),
    ("cos", f64::cos),
    ("tan", f64::tan),
    ("asin", f64::asin),
    ("acos", f64::acos),
    ("atan", f64::atan),
];

const TWO: &[NamedTwo] = &[
    ("pow", f64::powf),
    ("atan2", f64::atan2),
    ("hypot", f64::hypot),
];

/// Largest accepted distance from the standard library. Its log10 lies up to
/// two units from the correctly rounded value.
fn bound(name: &str) -> u64 {
    if name == "log10" {
        2
    } else {
        1
    }
}

fn package_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/execution/fol-runtime-fol")
}

struct Library {
    handle: *mut c_void,
    _fixture: TempFixture,
}

impl Library {
    fn load() -> Option<Self> {
        let compiler = fol_testkit::require_c_compiler()?;
        let fixture = TempFixture::new("native_runtime_math");
        let package = fixture.path().join("fol_runtime_fol");
        fol_testkit::copy_tree(&package_dir(), &package);
        let build = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build"])
            .current_dir(&package)
            .env("NO_COLOR", "1")
            .env("FOL_BACKEND", "direct")
            .env("FOL_CACHE_DIR", fixture.path().join("cache"))
            .output()
            .expect("run folc");
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        // The archive's symbols are hidden, so publish their addresses.
        let names = ONE.iter().map(|f| f.0).chain(TWO.iter().map(|f| f.0));
        let table: String = names
            .map(|name| {
                let symbol = format!("fol_rt_{name}_f64");
                format!("extern void {symbol}(void);\nvoid (*pure_{name})(void) = {symbol};\n")
            })
            .collect();
        let source = fixture.path().join("addresses.c");
        std::fs::write(&source, table).expect("write address table");
        let library = fixture.path().join("libpure.so");
        let link = Command::new(compiler)
            .args(["-shared", "-fPIC", "-nostdlib", "-Wl,-z,defs", "-o"])
            .arg(&library)
            .arg(&source)
            .arg(package.join(".fol/install/lib/libfol_runtime_fol.a"))
            .output()
            .expect("link shared object");
        assert!(
            link.status.success(),
            "{}",
            String::from_utf8_lossy(&link.stderr)
        );
        Some(Self {
            handle: open(&library),
            _fixture: fixture,
        })
    }

    fn address(&self, name: &str) -> *mut c_void {
        let symbol = CString::new(format!("pure_{name}")).expect("symbol name");
        let slot = unsafe { dlsym(self.handle, symbol.as_ptr()) } as *const *mut c_void;
        assert!(!slot.is_null(), "missing {name}");
        unsafe { *slot }
    }

    fn one(&self, name: &str) -> One {
        unsafe { std::mem::transmute::<*mut c_void, One>(self.address(name)) }
    }

    fn two(&self, name: &str) -> Two {
        unsafe { std::mem::transmute::<*mut c_void, Two>(self.address(name)) }
    }
}

fn open(path: &Path) -> *mut c_void {
    let raw = CString::new(path.to_str().expect("utf-8 path")).expect("library path");
    let handle = unsafe { dlopen(raw.as_ptr(), 2) };
    assert!(!handle.is_null(), "dlopen {}", path.display());
    handle
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> i32 {
        (self.next() % bound) as i32
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn sign(&mut self) -> f64 {
        if self.next() & 1 == 0 {
            1.0
        } else {
            -1.0
        }
    }

    /// A random significand at a binary exponent in [low, low + span).
    fn scaled(&mut self, low: i32, span: u64) -> f64 {
        let exponent = low + self.below(span);
        self.sign() * (1.0 + self.unit()) * 2f64.powi(exponent)
    }
}

/// Distance in representable values, counting both zeros as one.
fn distance(a: f64, b: f64) -> u64 {
    if a.is_nan() || b.is_nan() {
        return if a.is_nan() == b.is_nan() {
            0
        } else {
            u64::MAX
        };
    }
    let key = |v: f64| {
        let magnitude = (v.to_bits() << 1 >> 1) as i64;
        if v.is_sign_negative() {
            -magnitude
        } else {
            magnitude
        }
    };
    key(a).abs_diff(key(b))
}

struct Worst {
    name: &'static str,
    distance: u64,
    at: (f64, f64),
    differing: u64,
    total: u64,
}

impl Worst {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            distance: 0,
            at: (0.0, 0.0),
            differing: 0,
            total: 0,
        }
    }

    fn record(&mut self, at: (f64, f64), pure: f64, standard: f64) {
        let units = distance(pure, standard);
        self.total += 1;
        self.differing += u64::from(units > 0);
        if units > self.distance {
            (self.distance, self.at) = (units, at);
        }
        assert!(
            pure.is_nan() || pure.is_sign_negative() == standard.is_sign_negative(),
            "{} at {at:?}: {pure:e} and {standard:e} differ in sign",
            self.name
        );
    }

    fn finish(&self) {
        println!(
            "{:<6} max {} ulp at {:?}, {} of {} differ",
            self.name, self.distance, self.at, self.differing, self.total
        );
        assert!(
            self.distance <= bound(self.name),
            "{}: {} ulp at {:?}",
            self.name,
            self.distance,
            self.at
        );
    }
}

const SPECIAL: &[f64] = &[
    0.0,
    1.0,
    0.5,
    2.0,
    3.0,
    1.5,
    0.75,
    10.0,
    53.0,
    1022.0,
    1023.0,
    1024.0,
    1074.0,
    1075.0,
    709.782712893384,
    745.1332191019412,
    1e-300,
    1e300,
    1e18,
    1e22,
    9007199254740991.0,
    9007199254740993.0,
    std::f64::consts::PI,
    std::f64::consts::FRAC_PI_2,
    std::f64::consts::FRAC_PI_4,
    std::f64::consts::E,
    f64::MIN_POSITIVE,
    f64::EPSILON,
    f64::MAX,
    5e-324,
    f64::INFINITY,
    f64::NAN,
];

fn specials() -> impl Iterator<Item = f64> + Clone {
    SPECIAL.iter().flat_map(|&v| {
        let near = |step: i64| f64::from_bits(v.to_bits().wrapping_add_signed(step));
        [v, -v, near(1), -near(1), near(-1), -near(-1)]
    })
}

fn arguments(rng: &mut Rng, count: usize) -> Vec<f64> {
    let mut out: Vec<f64> = specials().collect();
    out.push(f64::from_bits(0x7ff0_0000_0000_0001));
    for exponent in -1074..1024 {
        for factor in [1.0, 1.5, 1.0 + f64::EPSILON, 2.0 - f64::EPSILON] {
            out.push(2f64.powi(exponent.max(-1022)) * 2f64.powi((exponent + 1022).min(0)) * factor);
        }
    }
    for power in 0..=22 {
        out.push(10f64.powi(power));
    }
    for multiple in 1..20_000 {
        out.push(f64::from(multiple) * std::f64::consts::FRAC_PI_4);
    }
    for round in 0..count {
        out.push(match round % 7 {
            0 => f64::from_bits(rng.next()),
            1 => rng.scaled(-30, 40),
            2 => rng.sign() * rng.unit() * 760.0,
            3 => 1.0 + rng.sign() * rng.unit() * 2f64.powi(-rng.below(54)),
            4 => rng.scaled(0, 1024),
            5 => rng.sign() * rng.unit(),
            _ => rng.sign() * f64::from(rng.below(16_000)) / 16.0,
        });
    }
    out
}

fn argument_pairs(rng: &mut Rng, count: usize) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = specials()
        .flat_map(|a| specials().map(move |b| (a, b)))
        .collect();
    let signaling = f64::from_bits(0x7ff0_0000_0000_0001);
    for v in [0.0, 1.0, f64::INFINITY, f64::NAN] {
        out.extend([(signaling, v), (v, signaling)]);
    }
    for round in 0..count {
        out.push(match round % 7 {
            0 => (f64::from_bits(rng.next()), f64::from_bits(rng.next())),
            1 => (rng.scaled(-3, 6), rng.scaled(-3, 8)),
            2 => (
                1.0 + rng.sign() * rng.unit() * 2f64.powi(-rng.below(53)),
                rng.scaled(-6, 60),
            ),
            3 => (
                rng.sign() * f64::from(rng.below(4096)),
                f64::from(rng.below(160) - 80) / 2.0,
            ),
            4 => {
                let base = rng.scaled(-300, 600);
                (base, base * (0.5 + rng.unit()))
            }
            5 => (rng.scaled(-1000, 2000), rng.scaled(-1000, 2000)),
            _ => {
                let base = rng.scaled(-1000, 2000).abs();
                (
                    base,
                    rng.sign() * (1000.0 + 80.0 * rng.unit()) / (base.log2().abs() + 0.01),
                )
            }
        });
    }
    out
}

#[test]
fn functions_of_one_argument_stay_within_an_ulp() {
    let Some(library) = Library::load() else {
        return;
    };
    let arguments = arguments(&mut Rng(1), 400_000);
    for &(name, standard) in ONE {
        let pure = library.one(name);
        let mut worst = Worst::new(name);
        for &x in &arguments {
            worst.record((x, 0.0), pure(x), standard(x));
        }
        worst.finish();
    }
}

#[test]
fn functions_of_two_arguments_stay_within_an_ulp() {
    let Some(library) = Library::load() else {
        return;
    };
    let arguments = argument_pairs(&mut Rng(2), 600_000);
    for &(name, standard) in TWO {
        let pure = library.two(name);
        let mut worst = Worst::new(name);
        for &(x, y) in &arguments {
            worst.record((x, y), pure(x, y), standard(x, y));
        }
        worst.finish();
    }
}

/// The value times 2^-shift rounded to nearest even.
fn shifted(value: u128, shift: u32) -> u128 {
    if shift == 0 {
        return value;
    }
    let (kept, lost) = (value >> shift, value << (128 - shift));
    let half = 1u128 << 127;
    kept + u128::from(lost > half || (lost == half && kept & 1 == 1))
}

#[test]
fn subnormal_powers_round_once() {
    let Some(library) = Library::load() else {
        return;
    };
    let pow = library.two("pow");
    let mut rng = Rng(3);
    let mut ties = 0;
    for _ in 0..400_000 {
        let exponent = 2 + rng.below(4) as u32;
        let width = 3 + rng.below(u64::from(100 / exponent) - 3) as u32;
        let base = (rng.next() % (1 << width.min(50))) | 1;
        let exact = u128::from(base).pow(exponent);
        // The result is exact * 2^-(exponent * scale) in units of 2^-1074.
        let drop = 1 + rng.below(126) as u32;
        if (1074 + drop) % exponent != 0 {
            continue;
        }
        let expected = shifted(exact, drop);
        if expected >= 1 << 52 {
            continue;
        }
        ties += u32::from(exact.trailing_zeros() + 1 == drop);
        let scale = ((1074 + drop) / exponent) as i32;
        let x = base as f64 * 2f64.powi(-scale);
        let found = pow(x, f64::from(exponent));
        assert_eq!(
            u128::from(found.to_bits()),
            expected,
            "{base} * 2^-{scale} ^ {exponent}"
        );
    }
    assert!(ties > 0, "no ties covered");
}

#[test]
fn hypot_rounds_the_exact_root() {
    let Some(library) = Library::load() else {
        return;
    };
    let hypot = library.two("hypot");
    let mut rng = Rng(4);
    for _ in 0..400_000 {
        // A full-width larger side keeps every result at integer resolution.
        let (a, b) = (
            rng.next() >> 11 | 1 << 52,
            rng.next() >> (11 + rng.below(30)),
        );
        let sum = u128::from(a).pow(2) + u128::from(b).pow(2);
        let found = hypot(a as f64, b as f64) as u128;
        // Results of 2^53 and above are even, with midpoints one unit away.
        let step = if found >= 1 << 53 { 2 } else { 1 };
        let twice = 2 * found;
        assert!(
            (twice - step).pow(2) <= 4 * sum && 4 * sum <= (twice + step).pow(2),
            "hypot({a}, {b}) = {found}"
        );
    }
}

#[test]
fn exact_results_are_exact() {
    let Some(library) = Library::load() else {
        return;
    };
    let pow = library.two("pow");
    // Integer powers up to 128 bits round like the exact integer, ties included.
    let mut ties = 0;
    for base in (1u128..3000)
        .chain((3000..200_000_000).step_by(9973))
        .chain((1 << 27) - 40..1 << 27)
    {
        let mut exact = base;
        for exponent in 2..128 {
            let Some(next) = exact.checked_mul(base) else {
                break;
            };
            exact = next;
            let drop = (128 - exact.leading_zeros()).saturating_sub(53);
            ties += u32::from(drop > 0 && exact.trailing_zeros() == drop - 1);
            let found = pow(base as f64, f64::from(exponent));
            assert_eq!(found, exact as f64, "{base}^{exponent}");
        }
    }
    assert!(ties > 100, "only {ties} ties covered");
    let hypot = library.two("hypot");
    for m in 2..400u32 {
        for n in 1..m {
            let (a, b) = (f64::from(m * m - n * n), f64::from(2 * m * n));
            assert_eq!(hypot(a, b), f64::from(m * m + n * n));
        }
    }
    let (log2, log10) = (library.one("log2"), library.one("log10"));
    for exponent in -1022..1024 {
        assert_eq!(log2(2f64.powi(exponent)), f64::from(exponent));
        assert_eq!(pow(2.0, f64::from(exponent)), 2f64.powi(exponent));
    }
    for exponent in 0..=22 {
        assert_eq!(log10(10f64.powi(exponent)), f64::from(exponent));
    }
    for root in 1..5000u32 {
        let root = f64::from(root);
        assert_eq!(pow(root * root, 0.5), root);
        assert_eq!(pow(root * root, 1.5), root * root * root);
        assert_eq!(pow(root, -1.0), 1.0 / root);
    }
}

/// Argument bits and the correctly rounded result of a 113-bit reference. Past
/// the first rows, the exact values lie within 2^-15 units of the midpoint of
/// two doubles.
const REFERENCE: &[(&str, &[[u64; 3]])] = &[
    // The double closest to a multiple of pi / 2, where reduction cancels most.
    ("cos", &[[0x7506ac5b262ca1ff, 0, 0xbc214ae72e6ba22f]]),
    ("tan", &[[0x7506ac5b262ca1ff, 0, 0xc3bd9ba9a7975636]]),
    ("sin", &[[0x7506ac5b262ca1ff, 0, 0x3ff0000000000000]]),
    (
        "exp",
        &[
            [0xbf91d9f2735d3dbf, 0, 0x3fef726d40254fc7],
            [0x3fdafecfbb55584e, 0, 0x3ff865337b2c947e],
            [0xc06cbd004e716ce9, 0, 0x2b33e8ab93bdc975],
            [0xbedde6e3c4019a6e, 0, 0x3feffff10c919c1f],
            [0x3f3f69bc8a976de8, 0, 0x3ff001f6baa02714],
            [0xc060e8b3c0133be5, 0, 0x33bcb79612e69be8],
            [0x3fc5379d2028d788, 0, 0x3ff2e2772e62b561],
            [0x40348f15979e43f8, 0, 0x41c9492b67e000b5],
            [0xbfb1181988198150, 0, 0x3fedeed9d001a6f5],
            [0x3e5c993c9f9c3d9e, 0, 0x3ff0000007264f29],
            [0x40022fb891b43b2d, 0, 0x40236c3da4b140f5],
            [0x3ff00003a80b1bcf, 0, 0x4005bf0f834beab3],
            [0xbf2b2ce3fb2c5700, 0, 0x3feffe4d3d4a18d0],
            [0xbf115493d9209e64, 0, 0x3fefff755c8d8cdd],
            [0x400f21537fedd93c, 0, 0x40487c90bff520c0],
            [0x3feadc8a06c19244, 0, 0x4002852ccbcad215],
            [0x40746c702d69e9fe, 0, 0x5d65b518e8c48c6d],
            [0x3edc6483de6071b6, 0, 0x3ff0000719228aaa],
            [0x3fe21a706362807d, 0, 0x3ffc2bf13b832f2a],
            [0x3fd8662bc43b84d6, 0, 0x3ff76cece8896722],
            [0x3ff0000000066565, 0, 0x4005bf0a8b1d08dc],
            [0x3fef5a58c70620f9, 0, 0x40054f9945151d29],
            [0xc0649e255cac669c, 0, 0x31106ff6f1cdd8a7],
            [0xc065b5dc12dac620, 0, 0x30458782b9511abe],
            [0xbfe331e954cdb5d6, 0, 0x3fe19092786566b6],
            [0x3ff0005558141d5b, 0, 0x4005bf7e8ae7c8b5],
            [0x4079eba9e0b31197, 0, 0x65541393f5b0f1c3],
            [0xc02fb76594794fca, 0, 0x3e8167c44e577b48],
            [0x408484497a653680, 0, 0x7b2223b021247f49],
            [0x3e2aeb8d2f4ac7ae, 0, 0x3ff0000000d75c69],
            [0xc0288f25e44fbb0a, 0, 0x3ed37c31fbe843a8],
            [0x402dac7c089f1357, 0, 0x41452fd6d38e7236],
        ],
    ),
    (
        "ln",
        &[
            [0x3fefffffffffff10, 0, 0xbd1e000000000071],
            [0x3ff0000000000130, 0, 0x3d32ffffffffff4c],
            [0x3ff00000000001b0, 0, 0x3d3afffffffffe94],
            [0x3ff0000000000190, 0, 0x3d38fffffffffec8],
            [0x3feffffffffffca0, 0, 0xbd3b00000000016d],
            [0x3feffffffffffda0, 0, 0xbd330000000000b5],
            [0x3feffffffffffc60, 0, 0xbd3d0000000001a5],
            [0x3ff00000000001f0, 0, 0x3d3efffffffffe20],
            [0x3ff0000000000068, 0, 0x3d19ffffffffffac],
            [0x3feffffffffffde0, 0, 0xbd31000000000091],
            [0x3ff0000000000006, 0, 0x3cd7fffffffffffc],
            [0x3fefffffffffffd8, 0, 0xbcf400000000000d],
            [0x3feffffffffffd20, 0, 0xbd37000000000109],
            [0x3feffffffffff7c0, 0, 0xbd50800000000221],
            [0x3fefffffffffff50, 0, 0xbd1600000000003d],
            [0x3ff0000000000078, 0, 0x3d1dffffffffff90],
            [0x3ff0000000000150, 0, 0x3d34ffffffffff24],
            [0x3ff00000000001d0, 0, 0x3d3cfffffffffe5c],
            [0x3feffffffffffff4, 0, 0xbcd8000000000005],
            [0x3ff0000000000048, 0, 0x3d11ffffffffffd8],
            [0x3ff0000000000420, 0, 0x3d507ffffffffde0],
            [0x3ff0000000000170, 0, 0x3d36fffffffffef8],
            [0x3ff0000000000110, 0, 0x3d30ffffffffff70],
            [0x3fefffffffffffc8, 0, 0xbcfc000000000019],
            [0x3fefffffffffff70, 0, 0xbd12000000000029],
            [0x3ff0000000000014, 0, 0x3cf3fffffffffff4],
            [0x3feffffffffffce0, 0, 0xbd39000000000139],
            [0x3ff000000000001c, 0, 0x3cfbffffffffffe8],
            [0x3fefffffffffff30, 0, 0xbd1a000000000055],
            [0x3ff0000000000058, 0, 0x3d15ffffffffffc4],
            [0x3feffffffffffd60, 0, 0xbd350000000000dd],
            [0x3feffffffffffc20, 0, 0xbd3f0000000001e1],
        ],
    ),
    (
        "log2",
        &[
            [0x4083a70a17f17a82, 0, 0x402297e14ce6c94d],
            [0x3fe6dcd911d57fa2, 0, 0xbfdf0b8011f16e93],
            [0x402dc03dc6cad257, 0, 0x400f28ae2e712ee8],
            [0x4526c367d820374b, 0, 0x4054e08d867f73cc],
            [0x3fc134bb80ebe7d0, 0, 0xc007294a57d982e0],
            [0x3f59bf8f35d8f000, 0, 0xc022a08fa4508aea],
            [0x40168a49321c350b, 0, 0x4003f49630e6f1f8],
            [0x5669bf996bf81170, 0, 0x40767afb8c0503b7],
            [0x7db9465de1f612c3, 0, 0x408ee546ed054de3],
            [0x484447fabf87ffa1, 0, 0x4060aaf23a9e8ef4],
            [0x74f692ef4f8b75a5, 0, 0x408a83f90310f1cb],
            [0x3fd79d393c10504e, 0, 0xbff703c4b5c29471],
            [0x4012e9d3fff85952, 0, 0x4001ee41a6031705],
            [0x126143eaf8f3ee7c, 0, 0xc086c71f1f298f34],
            [0x3feffffffffe5ec3, 0, 0xbdb2cf94aee7f882],
            [0x256884f0f1314dfd, 0, 0xc07a86257eb1024f],
            [0x4032109508684e20, 0, 0x4010b34f545d9a26],
            [0x0f13e85679b937a8, 0, 0xc0886d7a60bad6ff],
            [0x402b1cb28188c59e, 0, 0x400e1640554f31d0],
            [0x1504f9cd61b30d59, 0, 0xc08574dff130439a],
            [0x77ebd00ae8b6393e, 0, 0x408bfe61a0e49f3f],
            [0x4db6c15d1e8fceda, 0, 0x406b90429eecd92e],
            [0x3fe602a4fafd8467, 0, 0xbfe146c9c6832c12],
            [0x401c224714ffd548, 0, 0x4006838ef3e5d0ff],
            [0x7c981ce73f52d290, 0, 0x408e54bbdec30c81],
            [0x3feedfd30cf21083, 0, 0xbfaa73cf9bb0bc37],
            [0x6a155c873698a240, 0, 0x40851355e3005220],
            [0x3f7bf26919a11b12, 0, 0xc01cc8126e3e1c9b],
            [0x57378e44e34d08a0, 0, 0x407748ed986607d3],
            [0x0c205c6cbc17c95a, 0, 0xc089e7be1219ef6f],
            [0x673ae46857593e32, 0, 0x4083a5fe30f292ad],
            [0x35385043f26b11b8, 0, 0xc0656cae96c8a698],
        ],
    ),
    (
        "log10",
        &[
            [0x3fe30421bd357bc9, 0, 0xbfccee791237daf2],
            [0x3feb944a062db21b, 0, 0xbfb0877e25dba5fe],
            [0x62355ee3ced3d95b, 0, 0x4064a2e26427ec92],
            [0x402568b36a979d8a, 0, 0x3ff0791a57565736],
            [0x3fefffffffff8dd6, 0, 0xbd78ca586339c0fc],
            [0x3fe2e38a11db0aa8, 0, 0xbfcd4e120d9cdffc],
            [0x41dc61e374b510e8, 0, 0x40228f45b370b4ec],
            [0x2eeace3823612de7, 0, 0xc0547d40ddf87d37],
            [0x4d6d85e613f4ab24, 0, 0x40503f330a0c991c],
            [0x660a5f98186a76f4, 0, 0x4066f16b04a4d95a],
            [0x40d76768ee844c8e, 0, 0x401184b2fc235154],
            [0x3fefc0c19c952000, 0, 0xbf6b92adbbb3eff3],
            [0x3fdc3978aed6dcbc, 0, 0xbfd6c1648613ab60],
            [0x2f3fed63e1a369e3, 0, 0xc054181053dafd39],
            [0x3fe905a2f1e9e75e, 0, 0xbfbb590e9cd98569],
            [0x3fbc765e628b95c8, 0, 0xbfee86e98d20fd60],
            [0x71bfce59f12c824a, 0, 0x406dfd62704c49f0],
            [0x3fd6b53fdbfe1b90, 0, 0xbfdcccd0e9221b66],
            [0x70eb4d48dd524d78, 0, 0x406d7e08adb049c0],
            [0x27c11fe529b613e7, 0, 0xc05d1e05de054a16],
            [0x3ff00000001dba92, 0, 0x3de9d27516dfc4e2],
            [0x3feffffe348ebbf3, 0, 0xbe98f111a4e89d3d],
            [0x41bc334a5678dff2, 0, 0x402159963fff422c],
            [0x3fc8b20f4a0dbd84, 0, 0xbfe6ddeea8cb60d9],
            [0x09d5f02652ecb777, 0, 0xc07048e0dc38130a],
            [0x4dcc2f6a44df6a23, 0, 0x4050b18185b74759],
            [0x3fe7fecd32770dfb, 0, 0xbfc000c4c870e6cd],
            [0x5f997da0173e9d62, 0, 0x406310c0053b5774],
            [0x402725bcebb329bf, 0, 0x3ff103fbb8d2d442],
            [0x3fb27a3540a10308, 0, 0xbff243fe098f91ff],
            [0x3fea5f5d55a2d11f, 0, 0xbfb580eb006c5e1d],
            [0x4030c5ffbfda98eb, 0, 0x3ff3980d367fefcc],
        ],
    ),
    (
        "sin",
        &[
            [0x3fb38ecb0e9c9000, 0, 0x3fb389ec96d95471],
            [0x3fef60953fa12a14, 0, 0x3fea95e5ad89eb9f],
            [0x3f5a8effe12ff054, 0, 0x3f5a8eff1e0c6187],
            [0x3fbd080c94372de0, 0, 0x3fbcf82121a6d9fc],
            [0x3f3dc751d2839993, 0, 0x3f3dc751c1527ffb],
            [0x4022d28023d6f58b, 0, 0x3f8bf1349f3c5ce6],
            [0x572fc0dfe01d3b17, 0, 0xbfe76f77fdd7ad8d],
            [0x4020107d9db64fd1, 0, 0x3fef7e3c4c477128],
            [0xe12a206dee97f0db, 0, 0x3feff59b685c7924],
            [0x65fa3a455684264c, 0, 0xbfba62397889391a],
            [0xbfe59a764b77c42b, 0, 0xbfe3ffd4f2c221c2],
            [0x3ff0000c75d109e5, 0, 0x3feaed6205ef16b4],
            [0x3f55b943051b2d06, 0, 0x3f55b9429a510b85],
            [0x4023876486146c8e, 0, 0xbfd5529d1878973e],
            [0x3e571378911fda88, 0, 0x3e571378911fda87],
            [0x3ff006994b2c3d32, 0, 0x3feaf473b9f36def],
            [0xc379a96b3770402a, 0, 0xbfeb46d95a8c9bff],
            [0x3fe73d156e1f4145, 0, 0x3fe53fccaeda3ee2],
            [0x4aa789cc09332222, 0, 0xbfefefb505f2f1b8],
            [0x3fe565d2c3756299, 0, 0x3fe3d6a2686d5692],
            [0xbe6e3cf454a7e380, 0, 0xbe6e3cf454a7e37c],
            [0x403393e1068639ff, 0, 0x3fe54b5daffde9c0],
            [0x3ebfae4549747810, 0, 0x3ebfae454974635d],
            [0x3fef09ed5a4cfb8f, 0, 0x3fea654972ee197d],
            [0x3ffde03fc5f26c16, 0, 0x3fee9aa8183b161b],
            [0x3feffffffff05748, 0, 0x3feaed548f009702],
            [0x5e04e2fe20bd5bd7, 0, 0x3fe4d14b06b8d163],
            [0x3f0c55b431390a97, 0, 0x3f0c55b430fdccaf],
            [0x3feffffffff0d523, 0, 0x3feaed548f00db02],
            [0xf43114092be52713, 0, 0xbfe19c26e597d769],
            [0x4033b04f4ca4dcd0, 0, 0x3fe7cf7d2bca493f],
            [0x5957f8bea04b7da4, 0, 0x3feffab3ea0b9a6b],
        ],
    ),
    (
        "cos",
        &[
            [0x40277cec88f81bc4, 0, 0x3fe5c67e85a689fb],
            [0x3e46a09094c0e32f, 0, 0x3ff0000000000000],
            [0x736f0d9db71abf45, 0, 0x3fe8c5801c095e12],
            [0xbfe721e9cb3ab464, 0, 0x3fe7ff2834d21136],
            [0x3fefffffffff5511, 0, 0x3fe14a280fb59661],
            [0x3fefff10b8ce8172, 0, 0x3fe14af166496b23],
            [0x3fec03011b1491d6, 0, 0x3fe480bd6e3910ad],
            [0x3f9a6eb11d3e7d08, 0, 0x3feffd455e17b887],
            [0xbfba8873c17114b0, 0, 0x3fefd40a1082be2e],
            [0x408de47e6c2da1c8, 0, 0x3fab3e17dd059eec],
            [0x3ff00000000005c7, 0, 0x3fe14a280fb4fcd2],
            [0xbf079e657d9d6e7c, 0, 0x3fefffffff7489f1],
            [0x6830b13d74fe2344, 0, 0xbfe6776e8abab75f],
            [0x3fea37b873056cf4, 0, 0x3fe5d8efc1e73fd0],
            [0x59ff345bea45caa7, 0, 0x3fe407bdd892c2ff],
            [0xc0204585c5dc395d, 0, 0xbfd1cc37f7b2a5c8],
            [0xc01dfa907796c674, 0, 0x3fd680c571634003],
            [0x40317c0c0a77ee97, 0, 0x3fca281fd20b3be5],
            [0xc025ffca091c9395, 0, 0x3f7070f822a66706],
            [0xc032f09a6d26deb9, 0, 0x3fefde9f8add40f0],
            [0x4001adb9ee5a8454, 0, 0xbfe315daff070c0e],
            [0x7a5b407acf77d659, 0, 0x3fe0ceb57befcc58],
            [0x3f41c2a40d053160, 0, 0x3fefffffb1248e6e],
            [0x3fed81da12429a1f, 0, 0x3fe3552c8bf34bee],
            [0xc023fcfefee94802, 0, 0xbfeaf3b3e259386e],
            [0x3ff0000f6335ae78, 0, 0x3fe14a0e2a36ee96],
            [0x400aa89d190d2e87, 0, 0xbfef6b6f31b571ff],
            [0x3fea8635b5f24cfb, 0, 0x3fe59f54bbc97909],
            [0x3ff086b687559e99, 0, 0x3fe06516edbdb239],
            [0x4019b36f9ce8fe92, 0, 0x3fefad7e9d889239],
            [0x58075b490376d4ea, 0, 0xbfddf00d76174cfb],
            [0xbeb612b23caf143a, 0, 0x3fefffffffffe18d],
        ],
    ),
    (
        "tan",
        &[
            [0xbfea69ccaaa0c04c, 0, 0xbff155ac3b256249],
            [0x4033143f6e6df2c5, 0, 0x3fcde86827eecada],
            [0x3ff12ffd2ac1b941, 0, 0x3ffd8700adfbd3b3],
            [0xe989ce269ef8c502, 0, 0xbff7e9ef3eb6393a],
            [0x465fbfe2a683e834, 0, 0xc02cd15de9ec6258],
            [0x3fefffffff070616, 0, 0x3ff8eb245b1473f0],
            [0xbfe70aa746281694, 0, 0xbfec11abf490fba7],
            [0xbea541f1f5078604, 0, 0xbea541f1f5078925],
            [0x4eb46363dcee15a6, 0, 0xc0039cd0e1e771fb],
            [0xbfeff2d0ba6fc8b2, 0, 0xbff8d49dc88410f2],
            [0xc00140c7e1a1ccdc, 0, 0x3ff81cf34f21d88e],
            [0x3ff3428731a7302e, 0, 0x4004ceb406cb25b1],
            [0xe320be6f2cce4e0d, 0, 0xbfff69ce3bc80ad3],
            [0x4a2cb97a8fa36eea, 0, 0x3fed27e21bd19e37],
            [0xbfe47eff6b69622a, 0, 0xbfe7d9b4ad31b5aa],
            [0x4029957312962687, 0, 0x3fcd5dd2e4345b98],
            [0xff299dd16e62b26a, 0, 0x3fcb7a47b5b4df71],
            [0x3feb3c69d56f3f65, 0, 0x3ff241334fefa25c],
            [0x66b21afe8b4ff7c7, 0, 0x400bfca7fd7e103f],
            [0x7ee7a783bd3703cd, 0, 0x3feb622ca35e7b59],
            [0x5aebe32206c5f5f0, 0, 0xbfe1fbf03c26bc73],
            [0x3feffecf2a07515d, 0, 0x3ff8e91a5eb9db1d],
            [0xe2eb716759d4274f, 0, 0x40028d8d425028de],
            [0xbfdb6d8db5495bbc, 0, 0xbfdd3d8ad8e11121],
            [0xf481a421c7bb4ed6, 0, 0xbfeffff15a99e4bf],
            [0xc005b01bafc37de2, 0, 0x3fdd65fea64ac04f],
            [0xc030aaa0de346290, 0, 0xbff6c894d3a8e967],
            [0x3f91e9692a3b417b, 0, 0x3f91e9e0e6ca589e],
            [0xcf17c6aa33f9928f, 0, 0xbff8acd6acc9e1c3],
            [0xde48a662ca180c2c, 0, 0xbff0e4a99e8ea9f2],
            [0x4038267d4b78d028, 0, 0xbff7faa766662c87],
            [0xbfdad462c85293b6, 0, 0xbfdc852f38bc2736],
        ],
    ),
    (
        "asin",
        &[
            [0x3fefffffd13050b8, 0, 0x3ff9204572f7bf34],
            [0x3eaee8ef4b29c894, 0, 0x3eaee8ef4b29cd62],
            [0xbfd52c9523d0e63c, 0, 0xbfd594af707029df],
            [0x3fdd445798c75230, 0, 0x3fde659f80435b42],
            [0x3fa34443551d53d8, 0, 0x3fa3456d843c1fd8],
            [0xbfcfb777a0454af8, 0, 0xbfd00677f52ebdc0],
            [0x3fc2d86811cca660, 0, 0x3fc2ea0211e62a6a],
            [0x3fd69b167b453a88, 0, 0x3fd71ab9fedb4e59],
            [0x3feffffbecb3e72d, 0, 0x3ff919e81f2411a2],
            [0x3ec64f3b93c616da, 0, 0x3ec64f3b93c633c5],
            [0x3fe1556b38f3d3f9, 0, 0x3fe2515acb23529f],
            [0x3fef9df45091f5af, 0, 0x3ff6a7a1fe76dfb2],
            [0xbfc9053316a07b94, 0, 0xbfc92eb4e5f83fb2],
            [0x3fefc793434a40ef, 0, 0x3ff740f5d93be211],
            [0x3feffffff93c617c, 0, 0x3ff92154e0d4f9a7],
            [0x3fd9dd25995e9cda, 0, 0x3fdaa0107de154e5],
            [0xbe7943f455ec7c48, 0, 0xbe7943f455ec7c53],
            [0xbfe448f146584473, 0, 0xbfe5f88d25baeaff],
            [0x3fdc088225a66916, 0, 0x3fdd04690fe7893f],
            [0xbfecb671c4f57a13, 0, 0xbff1d1188572fb93],
            [0x3fe89bee08a54da4, 0, 0x3fec131499167f72],
            [0x3feffdaec9f686bc, 0, 0x3ff8c08e462783c0],
            [0xbfcc01c18bdd29b8, 0, 0xbfcc3c3bc8a90cbe],
            [0x3eda590951bb02c3, 0, 0x3eda590951bbc14b],
            [0x3fe9790e6dde9e93, 0, 0x3fed76666439bd51],
            [0xbe571364eb45714b, 0, 0xbe571364eb45714b],
            [0x3feffffffffd2f78, 0, 0x3ff921f49e5529e6],
            [0xbfd45b19448826ca, 0, 0xbfd4b737e2932fb6],
            [0x3fe3aafa85a33d9d, 0, 0x3fe52e555b004dda],
            [0xbfe0d14b4f012ed8, 0, 0xbfe1b51fa9123732],
            [0xbe57137ffe07413a, 0, 0xbe57137ffe07413b],
            [0x3fee9f7d3250c6fb, 0, 0x3ff46c0352bc1e18],
        ],
    ),
    (
        "acos",
        &[
            [0x3fecb7700c35afce, 0, 0x3fdd3f0af964931f],
            [0x3feff8cfef1c07f3, 0, 0x3fa573169a8fa33c],
            [0x3fd0d74815ab2f50, 0, 0x3ff4df518a6528fd],
            [0x3fee3f3317e6566c, 0, 0x3fd548683b4142ef],
            [0x3fe45087af3c9c37, 0, 0x3fec4198cb4ec072],
            [0x3fde79aab9eec426, 0, 0x3ff131222ab33e80],
            [0xbf1b595a01423862, 0, 0x3ff92268b9ac3575],
            [0xbfd24a77c360ecbe, 0, 0x3ffdc5267f338322],
            [0x3e57162fdf1a60ef, 0, 0x3ff921fb4e7ea121],
            [0xbfd3ddd05cbed0a2, 0, 0x3ffe2ecb348312bf],
            [0xbfe0548e33addaa2, 0, 0x4000d9d0bd04125d],
            [0x3ee439d6c500346e, 0, 0x3ff921f13758ca98],
            [0xbfbc3e901931ed04, 0, 0x3ffae6d0563f00f6],
            [0xbefa209aef429cd0, 0, 0x3ff9221574df1c67],
            [0xbfe380754c54a7e1, 0, 0x4001cf21f16c9468],
            [0x3fefb307ceb1db7f, 0, 0x3fc18f6a9b6be6d2],
            [0x3feffffffffda97d, 0, 0x3ed876e96a9a49c2],
            [0x3feffafeef7fda1b, 0, 0x3fa1e59aae71a7b6],
            [0x3fe76bb96589b313, 0, 0x3fe7fd768ad9a505],
            [0xbf7408197e761ec3, 0, 0x3ff9360372fe52b8],
            [0x3fec69bc18490584, 0, 0x3fde97e524faa872],
            [0x3fdd5b7e7de8692c, 0, 0x3ff18210a15e7f3d],
            [0x3fd27d51ed5aaed0, 0, 0x3ff4718a51e5b279],
            [0x3fae68260f71f462, 0, 0x3ff82e9579be5c70],
            [0x3fde8f47d3143b40, 0, 0x3ff12afc7641b3f3],
            [0x3fefffff20a2f57b, 0, 0x3f4de404c9528fe5],
            [0x3ef3f1ab09bb9c6d, 0, 0x3ff921e762992358],
            [0xbe67decb5272cf54, 0, 0x3ff921fb603392c2],
            [0x3fefffffffff91c0, 0, 0x3ec5000000000608],
            [0x3fd4e2f728447f54, 0, 0x3ff3d04bfc92e4b5],
            [0xbfe83aecc75581f1, 0, 0x4003703ba77dfe9b],
            [0xbfea00a5a07b6513, 0, 0x400427a608b4bd18],
        ],
    ),
    (
        "atan",
        &[
            [0xc0e3a095b232ade7, 0, 0xbff921e13e372eb7],
            [0xc102b0b1d7c7dd2b, 0, 0xbff921f47b0ca0f6],
            [0xbfc5f0c347742420, 0, 0xbfc5bab4073bdf8a],
            [0x3fefebfcc4adcbce, 0, 0x3fe917f694f178fd],
            [0xbf5cfafea03ebc64, 0, 0xbf5cfafca52b3aef],
            [0xbf4183f05eeef400, 0, 0xbf4183f042f24186],
            [0x3fe220fcb0137cc3, 0, 0x3fe07e827f9e05b4],
            [0x400bc25cccf27886, 0, 0x3ff4a4b0232bb77a],
            [0x3feffffeeee0ed9e, 0, 0x3fe921facbb4a1a1],
            [0x3ff000000afdf526, 0, 0x3fe921fb5f42223a],
            [0x3fe5c46825e702f6, 0, 0x3fe31d557c27314e],
            [0xc01854433179774a, 0, 0xbff68685b2c0048a],
            [0x3fefffffc6018cf7, 0, 0x3fe921fb3744f37a],
            [0xbecb5e2f1e3092e4, 0, 0xbecb5e2f1e302821],
            [0xc02e41b7d2321cee, 0, 0xbff813a00d97aabd],
            [0x3ff000011e5f3382, 0, 0x3fe921fc72a35698],
            [0x402f5ac2d960437c, 0, 0x3ff81d10b2765b8e],
            [0x3febe4e14e655868, 0, 0x3fe6f1452b4a5244],
            [0x4102b0b1d7c7dd2b, 0, 0x3ff921f47b0ca0f6],
            [0xbfe3ab88282936a4, 0, 0xbfe1a305d5adf9e5],
            [0xc077b2513cec5eae, 0, 0xbff9172db37f65ef],
            [0x3fedbb459a33fe88, 0, 0x3fe7f5153e70ac23],
            [0x3ff0043377663d49, 0, 0x3fe9262e3e8625ef],
            [0x3fed892426941df8, 0, 0x3fe7da18807e61e6],
            [0x3f9f2280fbc6d4d2, 0, 0x3f9f200c8e425ece],
            [0x3ff002b109eb0281, 0, 0x3fe924ac243dbc72],
            [0xbfeb8121cb44b5d9, 0, 0xbfe6b83f3fa78238],
            [0xbea1460709e87ce1, 0, 0xbea1460709e87b33],
            [0xbfdf66af4f2ec808, 0, 0xbfdd314ab13bd6c7],
            [0xbf66cc4c9013aa89, 0, 0xbf66cc48b4a3c278],
            [0x40e3a095b232ade7, 0, 0x3ff921e13e372eb7],
            [0x3fe8ff78d7567558, 0, 0x3fe538a18c75edc2],
        ],
    ),
    (
        "pow",
        &[
            [0x304fbee6e80f0da2, 0x3ff89b88bc38f83c, 0x27e6759bed810978],
            [0xc19eeca2ac000000, 0x4008000000000000, 0xc4fce15d05181833],
            [0x4d0f60e40a1b62a8, 0xc0082bf2aaddaae8, 0x1847e72928b1e0d5],
            [0x3ff0000080ef36f4, 0x40941d6dc051090c, 0x3ff0028893f48b76],
            [0x5debc40838484bc8, 0x4000dbb2f74b16d1, 0x7f20af594de96211],
            [0xc0a1520000000000, 0x4040800000000000, 0xd6db60e48423aea7],
            [0x433fffffffffffff, 0xc008000000000000, 0x3600000000000002],
            [0x401cfb8e632e3b96, 0x4015f9d0cf85d0a4, 0x40e9efa3c5b22a78],
            [0x4012ab78be65713c, 0x401ae6eb16bea81d, 0x40dedfe56f2289ee],
            [0x3ff568a106225590, 0xc01e47499304730a, 0x3fbc3e255d09af2f],
            [0x3ff0000000059b3a, 0xc144fc8f2c841dd7, 0x3feffe296ba57d41],
            [0x3c4bf6debab3e608, 0x400220fd1334bdf2, 0x37b172d19360e5d6],
            [0x3ff00000034688a7, 0xc18e015c7dee1a10, 0x3fddb26f4ae0ac61],
            [0x3fefffffffffffdd, 0xc2f7d28cf622f588, 0x40146279a126677a],
            [0xc18ae0a168000000, 0x4008000000000000, 0xc4c2f60e71a6fe36],
            [0x3ff000000035d115, 0xc20b5c11d3b8414a, 0x3ee52d4d5bbf78b8],
            [0x3a58f7f1fa1933ca, 0x4007e89a55bedb28, 0x2f3ed8636e47dc17],
            [0xc0acaa0000000000, 0xc026000000000000, 0xb7cadadef6e6b1d9],
            [0xc17c8b95f0000000, 0x4008000000000000, 0xc496b6e512b2fcfc],
            [0x3fefffff57b369d3, 0x409de29aafc75aaa, 0x3feffb16f6da4bf3],
            [0x418b823148000000, 0x4008000000000000, 0x44c45413f2dd8143],
            [0x401b8010f218bd60, 0x40001aedddf5fd34, 0x40483d71cf530f0f],
            [0x7b6c276545916616, 0x3ff0c2f9b14890a6, 0x7e416c8e295c46a6],
            [0x4010396137200a06, 0xc043ae6c33316702, 0x3af663403a83ebe9],
            [0x4b65ae93a022b60a, 0xc00d04d0bed0ab02, 0x1658535d8c340277],
            [0x3ff00000005daa77, 0x420a1bfa5635bd0c, 0x41a7a70be6b9654c],
            [0xc0a03a0000000000, 0x4040800000000000, 0xd6a9726c1b03e9bd],
            [0x40a83a0000000000, 0x4037000000000000, 0x509b35027adfe970],
            [0x3fed700099cf17d8, 0xc0411b84a71b1ad8, 0x403163654a0bb380],
            [0x4012d0a424069854, 0xc037d176a2482cd3, 0x3c9bc0d9ada4e1f8],
            [0x40a1520000000000, 0x4040800000000000, 0x56db60e48423aea7],
            [0xc1a49d75da000000, 0x4008000000000000, 0xc5111c8384eed3be],
        ],
    ),
    (
        "atan2",
        &[
            [0x41991f4cc4000000, 0x4000000000000000, 0x3ff921fb4f2bd5cd],
            [0x4017d9aa2cddf53a, 0xc03a706a0e0a66fb, 0x40075bb71bb6179c],
            [0x4090000000000000, 0x433fffffffffffff, 0x3d40000000000000],
            [0x40a5280000000000, 0x403f000000000000, 0x3ff8f31836c1102a],
            [0xbfe362c239c4836e, 0x3fffc300464f378c, 0xbfd2f4e7c49e516c],
            [0x11eb24b0cc8a6e94, 0x37a3d722ffa96398, 0x1a35e3ad11f6b0ef],
            [0x3feffffffffffef4, 0x41505e54e3da2ae0, 0x3e8f47957c819b3b],
            [0xb2427e885e8dbb53, 0xb240d67ac3d25526, 0xc002798a8770dcf7],
            [0xc0a8da0000000000, 0xc036000000000000, 0xbff93e4f3b7edd44],
            [0x3fefffebe9d0a31d, 0x4045a47535f6032b, 0x3f97a71efc85800c],
            [0xc00c29ec2912481d, 0x401aa98fc72c8f06, 0xbfdf194738b32f0b],
            [0xbfe59efe4cedeb40, 0x403ff422a7270ef2, 0xbf95a6320ee98510],
            [0xc19669f6ac000000, 0x4000000000000000, 0xbff921fb4e8e3a3f],
            [0x8abb038bb95ece3a, 0x16dec99c433747cb, 0xb3cc13e3ec90a451],
            [0x3fbe18c52f8f8e70, 0xc043d919fc1c17a8, 0x40091bea9535274c],
            [0xc1586db140000000, 0x4000000000000000, 0xbff921fb006e04e4],
            [0x3feffffffffff814, 0x40e5bec986849116, 0x3ef78b9c9bb3f175],
            [0x41a05f03f2000000, 0x4008000000000000, 0x3ff921fb4e66ffc8],
            [0x401776976f29e3a9, 0x401e925fea0464ce, 0x3fe4f271a8ea9bbd],
            [0xc0a5280000000000, 0x403f000000000000, 0xbff8f31836c1102a],
            [0x41949b72c4000000, 0x4008000000000000, 0x3ff921fb4af2fe22],
            [0xc00d53eea11ee21a, 0xc04262698f3edd92, 0xc00856762b8b8f09],
            [0x484cf50276525774, 0x5f7de5142e100b6d, 0x28beff067fc87c9e],
            [0x3ff000002f3ccd42, 0x417f6e0194f31b11, 0x3e604a527960822d],
            [0x2d7ff14fced70fca, 0x2d792a1d5fae693b, 0x3fece9c5b232c908],
            [0x52dd5b87314f2b45, 0x52bf680ec27abc72, 0x3ff4f390faeb9cff],
            [0x3ff000000006f344, 0xc1a0b8224eef9811, 0x400921fb534f307f],
            [0x3feef7ce7756de4b, 0x428286252b7bc960, 0x3d5abf98a1292f12],
            [0x4018b8d752197b71, 0xc03096453e0bdeab, 0x40064782ca9e976b],
            [0x40042c21222c869c, 0x40415db47ccc088e, 0x3fb28d944a2f6be4],
            [0x9d7fcd3c7441d1e7, 0x279b0c45dc67e196, 0xb5d2cfe29ba57f86],
            [0xc019880645c446a6, 0x40314765548a9dcc, 0xbfd6a5863a2aa8ca],
        ],
    ),
    (
        "hypot",
        &[
            [0x41a00006d2000000, 0x4000000000000000, 0x41a00006d2000000],
            [0x46f3d21f7feb9d40, 0xc70299d02ca606e6, 0x47051382fb5d91a4],
            [0xc16d0cb5a0000000, 0x4000000000000000, 0x416d0cb5a0000046],
            [0xc9ed6881b204e8a1, 0x49ea9957d6183d36, 0x49f3d3916e0df714],
            [0x41a0000afe000000, 0x4000000000000000, 0x41a0000afe000000],
            [0x4010859f8ac5f770, 0x403048d2b329bc41, 0x4030ccd615ce31f4],
            [0xb15b5099cbb671de, 0xb16bada77e3ef397, 0x316edd4df3b36219],
            [0xc18c71c768000000, 0x4000000000000000, 0x418c71c768000004],
            [0xc195555064000000, 0x4000000000000000, 0x4195555064000002],
            [0x4195555adc000000, 0x4000000000000000, 0x4195555adc000001],
            [0x3feffffd3aa697ec, 0xbfaad581144203d2, 0x3ff0059dc18d7bb3],
            [0x419555562c000000, 0x4000000000000000, 0x419555562c000001],
            [0xc19cccd1cc000000, 0x4008000000000000, 0x419cccd1cc000002],
            [0x4195555604000000, 0x4000000000000000, 0x4195555604000001],
            [0x41a000084e000000, 0x4000000000000000, 0x41a000084e000000],
            [0x419000002c000000, 0x4008000000000000, 0x419000002c000004],
            [0x478a4eb1c3704ae3, 0x47923070e49c120c, 0x4796726e593e8753],
            [0x522bd1a19c949f58, 0xd22d7c414db34134, 0x523444c7e66c191d],
            [0x3ff18afdd4d00891, 0xbff20187e679fb74, 0x3ff9239643be1212],
            [0xc126567a00000000, 0x4008000000000000, 0x4126567a0000ce49],
            [0xc008c72cc68c2c79, 0xbfd22a62a1741e50, 0x4008e1c1368029c6],
            [0xc00bd6f410364114, 0x402e21f0003cee81, 0x402eed08a391b08c],
            [0x419cccd0ac000000, 0x4008000000000000, 0x419cccd0ac000002],
            [0xc1955553c4000000, 0x4000000000000000, 0x41955553c4000002],
            [0x3ff0000000038298, 0xc00580073d8046f6, 0x4006f0b3c4810c0b],
            [0x3ff00000009d678b, 0xbfac6a94efcbf40b, 0x3ff0064dbca2164f],
            [0xcbe4175638bdb4a0, 0x4beaedb940316729, 0x4bf0cc8106f2cdba],
            [0x415025ad40000000, 0x4008000000000000, 0x415025ad40000475],
            [0x3fef31c1b023c22e, 0xbff589acc5416f61, 0x3ffa979ead914683],
            [0x401c7aa4a6a97ab4, 0xc016b78a15f14a83, 0x402236fdf175770b],
            [0x4a5c2c9226e04499, 0xca69b22fb533cd0b, 0x4a6d4ddaea6f58e8],
            [0x3ff0000000000001, 0xc17c71c47a9b0ded, 0x417c71c47a9b0df2],
        ],
    ),
];

#[test]
fn hard_arguments_round_correctly() {
    let Some(library) = Library::load() else {
        return;
    };
    for &(name, rows) in REFERENCE {
        for &[x, y, expected] in rows {
            let (x, y) = (f64::from_bits(x), f64::from_bits(y));
            let found = if TWO.iter().any(|f| f.0 == name) {
                library.two(name)(x, y)
            } else {
                library.one(name)(x)
            };
            assert_eq!(found.to_bits(), expected, "{name} at {x:e}, {y:e}");
        }
    }
}

#[test]
fn generated_tables_are_current() {
    for (name, text) in [
        ("unicode_tables.asm", tables::unicode_asm()),
        ("libm_tables.asm", tables::libm_asm()),
    ] {
        let kept = std::fs::read_to_string(package_dir().join("src").join(name)).expect("table");
        assert!(kept == text, "{name} differs from tools/generate_tables.rs");
    }
}
