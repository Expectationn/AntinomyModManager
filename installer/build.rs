//! Packs the files named in `ANTINOMY_PAYLOAD` (a folder) into the setup program.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};

const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
 processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
<supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
<dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
</windowsSettings></application></assembly>"#;

fn files(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).expect("the payload folder").flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=ANTINOMY_PAYLOAD");
    println!("cargo:rerun-if-changed=../ui/icons/app.ico");
    let target = Path::new(&env::var_os("OUT_DIR").unwrap()).join("payload.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(target).unwrap());
    // Without a payload, as in tests, the setup program holds nothing and says so
    if let Some(folder) = env::var_os("ANTINOMY_PAYLOAD").map(PathBuf::from) {
        let mut all = Vec::new();
        files(&folder, &mut all);
        all.sort();
        let options = zip::write::SimpleFileOptions::default().compression_level(Some(9));
        for file in all {
            println!("cargo:rerun-if-changed={}", file.display());
            let name = file.strip_prefix(&folder).unwrap().to_string_lossy().replace('\\', "/");
            zip.start_file(name, options).unwrap();
            zip.write_all(&fs::read(&file).unwrap()).unwrap();
        }
    }
    zip.finish().unwrap();

    winresource::WindowsResource::new()
        .set_icon("../ui/icons/app.ico")
        .set_manifest(MANIFEST)
        .set("ProductName", "Antinomy Mod Manager")
        .set("FileDescription", "Antinomy Mod Manager Installer")
        .set("LegalCopyright", "Copyright © 2026 Expectationn. GPL-3.0")
        .compile()
        .expect("the program's icon could not be added");
}
