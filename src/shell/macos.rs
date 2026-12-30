use super::{command, document, worker};
use anyhow::{Context, Result, ensure};
use objc2::rc::Retained;
use objc2_foundation::NSString;
use std::{
    ffi::c_void,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
    ptr::{addr_of, null, null_mut},
};

pub(super) fn reveal(path: &Path) -> Result<()> {
    ensure!(
        command("/usr/bin/open")
            .args(["-R", "--"])
            .arg(path)
            .status()?
            .success(),
        "Finder could not reveal this item"
    );
    Ok(())
}

pub(super) async fn choose(path: PathBuf) -> Result<()> {
    worker(move || {
        // Standard Additions presents the installed-application picker. No
        // filename, URL or user-provided text enters the script itself.
        let picker = r#"try
    set selectedApp to choose application with prompt "Open this download with" as alias
    return POSIX path of selectedApp
on error number -128
    return ""
end try"#;
        let result = command("/usr/bin/osascript")
            .args(["-e", picker])
            .stdout(Stdio::piped())
            .output()?;
        ensure!(
            result.status.success(),
            "macOS could not show the app chooser"
        );
        let selected = std::str::from_utf8(&result.stdout)?.trim_end_matches(['\r', '\n']);
        if selected.is_empty() {
            return Ok(());
        }
        let app = Path::new(selected);
        ensure!(
            app.is_absolute() && app.is_dir() && super::extension(app) == "app",
            "Select an installed application"
        );
        let status = command("/usr/bin/open")
            .arg("-a")
            .arg(app)
            .arg("--")
            .arg(document(&path)?)
            .status()?;
        ensure!(
            status.success(),
            "The selected application could not open the download"
        );
        Ok(())
    })
    .await
}

type Cf = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFURLQuarantinePropertiesKey: Cf;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: Cf,
        path: *const u8,
        len: isize,
        directory: u8,
    ) -> Cf;
    fn CFDictionaryCreate(
        allocator: Cf,
        keys: *const Cf,
        values: *const Cf,
        count: isize,
        key_callbacks: Cf,
        value_callbacks: Cf,
    ) -> Cf;
    fn CFURLSetResourcePropertyForKey(url: Cf, key: Cf, value: Cf, error: *mut Cf) -> u8;
    fn CFRelease(value: Cf);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    static kLSQuarantineTypeKey: Cf;
    static kLSQuarantineTypeWebDownload: Cf;
    static kLSQuarantineAgentNameKey: Cf;
}

pub(super) fn quarantine(path: &Path) -> Result<()> {
    let name = NSString::from_str("Rill");
    let bytes = path.as_os_str().as_bytes();
    let len = isize::try_from(bytes.len()).context("File path too long")?;
    // SAFETY: use retained CF objects and the framework's own key/value
    // callbacks. NSString bridges to CFString. All arrays and the path
    // buffer live through the call, and Create results are released once.
    // Never put a source URL, signed query, or browser referrer into metadata.
    let marked = unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(null(), bytes.as_ptr(), len, 0);
        ensure!(
            !url.is_null(),
            "Could not locate the download for macOS quarantine"
        );
        let keys = [kLSQuarantineTypeKey, kLSQuarantineAgentNameKey];
        let values = [kLSQuarantineTypeWebDownload, Retained::as_ptr(&name).cast()];
        let details = CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            keys.len() as isize,
            addr_of!(kCFTypeDictionaryKeyCallBacks),
            addr_of!(kCFTypeDictionaryValueCallBacks),
        );
        let success = !details.is_null()
            && CFURLSetResourcePropertyForKey(
                url,
                kCFURLQuarantinePropertiesKey,
                details,
                null_mut(),
            ) != 0;
        if !details.is_null() {
            CFRelease(details);
        }
        CFRelease(url);
        success
    };
    ensure!(
        marked,
        "macOS could not quarantine this download on the selected filesystem"
    );
    Ok(())
}
