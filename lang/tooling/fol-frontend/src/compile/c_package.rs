//! Places a library where C programs and build tools look for it.

use crate::{FrontendError, FrontendErrorKind, FrontendResult};
use fol_build::graph::VersionedLibrary;
use std::path::Path;

/// Copies a product to its place. A versioned library gets its full name, and
/// the shorter names lead to it.
pub(super) fn install_product(
    product: &Path,
    destination: &Path,
    versioned: Option<&VersionedLibrary>,
) -> std::io::Result<()> {
    // A copy onto a link would write through it.
    if destination.is_symlink() {
        std::fs::remove_file(destination)?;
    }
    let Some(versioned) = versioned else {
        return std::fs::copy(product, destination).map(drop);
    };
    let file = destination.with_file_name(&versioned.file);
    std::fs::copy(product, &file)?;
    let loaded = destination.with_file_name(&versioned.soname);
    lead(&loaded, &versioned.file)?;
    lead(destination, &versioned.soname)
}

/// Makes `name` lead to `target` in the same directory.
fn lead(name: &Path, target: &str) -> std::io::Result<()> {
    if name.is_symlink() || name.exists() {
        std::fs::remove_file(name)?;
    }
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, name);
    #[cfg(not(unix))]
    return std::fs::copy(name.with_file_name(target), name).map(drop);
}

/// The description of a library for `pkg-config`. Its paths follow the file,
/// so the installed directory can move.
pub(super) fn pkg_config(package_root: &Path, library: &str) -> FrontendResult<String> {
    let build = package_root.join("build.fol");
    let package = fol_package::parse_package_metadata_from_build(&build)
        .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string()))?;
    let described = package.description.unwrap_or_else(|| package.name.clone());
    let description = described.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(format!(
        "prefix=${{pcfiledir}}/../..\n\
         libdir=${{prefix}}/lib\n\
         includedir=${{prefix}}/include\n\n\
         Name: {library}\n\
         Description: {description}\n\
         Version: {}\n\
         Libs: -L${{libdir}} -l{library}\n\
         Libs.private: -lpthread -ldl -lm\n\
         Cflags: -I${{includedir}}\n",
        package.version
    ))
}
