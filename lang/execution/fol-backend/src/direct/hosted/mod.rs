//! Links programs without a C compiler: those for the computer that builds them,
//! for the glibc of another processor, and for Windows.
//!
//! A program is made of its own object, its assembly files, and the members of
//! the runtime that they use. All else comes from the C library, which the
//! program is bound to when it starts.

mod image;
mod import_library;
mod library;
pub mod machine;
mod object;
mod publish;
mod windows;

use super::x86_64::win64;
use super::{ar, translate};
use fol_types::tables::HashMap;
use image::Image;
use library::{Host, Import};
use machine::Machine;
use object::{Object, Refusal};
pub use publish::write_program;
use std::collections::BTreeSet;

/// The name of the first header of the program.
const HEADER: &str = "__ehdr_start";

/// A symbol by the object that defines it and its number there.
type Definition = (usize, usize);

/// The objects of a program and the global symbols that they define.
struct Program<'a> {
    machine: &'a Machine,
    objects: Vec<Object<'a>>,
    known: HashMap<&'a str, Definition>,
}

impl<'a> Program<'a> {
    fn add(&mut self, object: Object<'a>) -> Result<(), Refusal> {
        let number = self.objects.len();
        for (at, symbol) in object.symbols.iter().enumerate() {
            let is_defined = symbol.is_global && symbol.section.is_some();
            if is_defined && self.known.insert(symbol.name, (number, at)).is_some() {
                return Err(format!("symbol '{}' is defined twice", symbol.name));
            }
        }
        self.objects.push(object);
        Ok(())
    }

    /// The names that the objects use and none of them defines.
    fn missing(&self) -> BTreeSet<&'a str> {
        let symbols = self.objects.iter().flat_map(|object| &object.symbols);
        symbols
            .filter(|symbol| symbol.is_global && symbol.section.is_none())
            .map(|symbol| symbol.name)
            .filter(|name| *name != HEADER && !self.known.contains_key(name))
            .collect()
    }
}

/// The C library of this computer that programs are linked with.
pub fn system() -> Option<String> {
    Host::find().map(|host| host.name())
}

/// Links objects and the members of an archive that they need into a program for
/// Linux.
pub fn link(
    objects: &[Vec<u8>],
    archive: Option<&[u8]>,
    machine: &Machine,
) -> Result<Vec<u8>, Refusal> {
    let is_own = machine.number == machine::X86_64.number;
    let host = Host::find();
    if is_own && host.is_none() {
        return Err("no C library was found on this computer".to_string());
    }
    let own = |source| {
        let mut module = asma::syntax::parse_module(source).map_err(|error| error.to_string())?;
        translate::prepare(&mut module);
        let assembled = asma::assemble_module(&module);
        let mut assembled = assembled.map_err(|error| error.to_string())?;
        translate::emit(&mut assembled, machine.spec).map_err(|error| error.to_string())
    };
    let (start, at_fork) = (own(machine.start)?, own(machine.at_fork)?);

    let members = archive.map_or(Ok(Vec::new()), ar::read)?;
    let mut program = Program {
        machine,
        objects: Vec::new(),
        known: HashMap::default(),
    };
    for file in objects.iter().chain([&start]) {
        program.add(Object::read(file, machine)?)?;
    }
    let files = members.iter().map(|member| member.bytes.as_slice());
    let files = files.chain([at_fork.as_slice()]);
    let files = files.map(|file| Object::read(file, machine));
    add_needed(&mut program, files.collect::<Result<_, _>>()?, &[])?;

    // The functions are the same everywhere, so this computer's C library tells
    // whether one exists. Only its own programs ask for its versions.
    let names = program.missing();
    let imports = match &host {
        Some(host) => host.imports(names)?,
        None => names
            .into_iter()
            .map(|name| (name, Import::usual()))
            .collect(),
    };
    if let (true, Some(host)) = (is_own, &host) {
        return Image::new(&program, &host.loader, &imports).write();
    }
    let imports = imports.into_iter().map(|(name, _)| (name, Import::usual()));
    let imports: Vec<_> = imports.collect();
    Image::new(&program, machine.loader, &imports).write()
}

/// Links objects and the members of the runtime that they need into a program
/// for Windows, whose start is one of these members.
pub fn link_for_windows(objects: &[Vec<u8>], runtime: &[u8]) -> Result<Vec<u8>, Refusal> {
    let runtime = ar::read(runtime)?;
    windows::write(&windows_program(objects, &runtime, "_start")?, None)
}

/// Links a shared library for Windows, by its file name, and writes the library
/// that programs are linked with to use it.
pub fn link_library_for_windows(
    objects: &[Vec<u8>],
    runtime: &[u8],
    name: &str,
) -> Result<(Vec<u8>, Vec<u8>), Refusal> {
    let runtime = ar::read(runtime)?;
    let program = windows_program(objects, &runtime, windows::LIBRARY_START)?;
    let functions = program.known.keys().filter_map(|symbol| {
        let function = symbol.strip_prefix(win64::ENTRY)?;
        Some((function, *symbol))
    });
    let functions = functions.collect();
    let library = windows::Library { name, functions };
    let names: Vec<_> = library
        .functions
        .keys()
        .map(|name| name.to_string())
        .collect();
    let imports = import_library::write(name, &names)?;
    Ok((windows::write(&program, Some(&library))?, imports))
}

fn windows_program<'a>(
    objects: &'a [Vec<u8>],
    runtime: &'a [ar::Member],
    start: &'static str,
) -> Result<Program<'a>, Refusal> {
    let machine = &machine::X86_64;
    let mut program = Program {
        machine,
        objects: Vec::new(),
        known: HashMap::default(),
    };
    for file in objects {
        program.add(Object::read(file, machine)?)?;
    }
    let members = runtime.iter();
    let members = members.map(|member| Object::read(&member.bytes, machine));
    add_needed(&mut program, members.collect::<Result<_, _>>()?, &[start])?;
    Ok(program)
}

/// Adds the members that define what the program misses or `also` names, in their
/// own order.
fn add_needed<'a>(
    program: &mut Program<'a>,
    members: Vec<Object<'a>>,
    also: &[&'a str],
) -> Result<(), Refusal> {
    let mut makers: HashMap<&str, usize> = HashMap::default();
    for (number, member) in members.iter().enumerate() {
        for symbol in &member.symbols {
            if symbol.is_global && symbol.section.is_some() {
                makers.entry(symbol.name).or_insert(number);
            }
        }
    }
    let mut needed = BTreeSet::new();
    let mut missing: Vec<&str> = program.missing().into_iter().collect();
    missing.extend(also);
    while let Some(name) = missing.pop() {
        let Some(&number) = makers.get(name) else {
            continue;
        };
        if needed.insert(number) {
            let used = members[number].symbols.iter();
            let used = used.filter(|symbol| symbol.is_global && symbol.section.is_none());
            missing.extend(used.map(|symbol| symbol.name));
        }
    }
    let members = members.into_iter().enumerate();
    let mut chosen = members.filter(|(number, _)| needed.contains(number));
    chosen.try_for_each(|(_, member)| program.add(member))
}

#[cfg(all(test, target_os = "linux", target_env = "gnu", target_arch = "x86_64"))]
mod tests {
    use super::{ar, link, machine::X86_64};
    use asma::target::TargetSpec;
    use std::process::Command;

    fn object(source: &str) -> Vec<u8> {
        let source = format!(".arch x86_64\n.abi sysv64\n{source}");
        asma::assemble_source_to_object(&source, TargetSpec::X86_64_LINUX_ELF).unwrap()
    }

    fn archive(sources: &[&str]) -> Vec<u8> {
        let member = |(at, source): (usize, &&str)| ar::Member {
            name: format!("{at}.o"),
            bytes: object(source),
        };
        ar::write(&sources.iter().enumerate().map(member).collect::<Vec<_>>()).unwrap()
    }

    const MAIN: &str = "
.section .data, align=8
numbers:
    .quad 30
.section .bss, align=64
sum:
    .zero 4096
.section .text, align=16
.export fn main() -> i32 {
    sub rsp, 8
    xor edi, edi
    xor esi, esi
    xor edx, edx
    call @pthread_atfork
    test eax, eax
    jnz .failed
    mov rdi, [rip + @numbers]
    call @add_length
    mov [rip + @sum], rax
    mov edi, [rip + @sum]
    call @exit
.failed:
    mov eax, 1
    add rsp, 8
    ret
}
";

    const LENGTH: &str = "
.section .rodata, align=8
text:
    .ascii \"twelve bytes\\0\"
.section .text, align=16
.export fn add_length(to: u64) -> u64 {
    push rbx
    mov rbx, rdi
    lea rdi, [rip + @text]
    call @strlen
    add rax, rbx
    pop rbx
    ret
}
";

    #[test]
    fn a_program_runs_with_the_members_it_needs() {
        let unused = "
.section .text, align=16
.export fn unused() -> void {
    jmp @no_such_function
}
";
        let runtime = archive(&[unused, LENGTH]);
        let program = link(&[object(MAIN)], Some(&runtime), &X86_64).unwrap();
        assert!(program == link(&[object(MAIN)], Some(&runtime), &X86_64).unwrap());

        let fixture = fol_testkit::TempFixture::new("hosted_program");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let path = fixture.path().join("program");
        super::write_program(&path, &program).unwrap();
        let status = Command::new(&path).status().unwrap();
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    fn what_cannot_be_linked_is_named() {
        let refusal = |objects: &[Vec<u8>], runtime| link(objects, runtime, &X86_64).unwrap_err();
        let missing = refusal(&[object(MAIN)], None);
        assert!(missing.contains("'add_length'"), "{missing}");
        let twice = refusal(&[object(MAIN), object(MAIN)], None);
        assert!(twice.contains("'main' is defined twice"), "{twice}");
        let text = refusal(&[b"not an object".to_vec()], None);
        assert!(text.contains("ELF"), "{text}");
    }
}
