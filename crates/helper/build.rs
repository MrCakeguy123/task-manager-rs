fn main() {
    let mut r = winresource::WindowsResource::new();
    r.set("FileDescription", "Task Manager sensor helper");
    r.set("ProductName", "Task Manager RS");
    r.set("CompanyName", "Task Manager RS");
    // Elevation is asked for by the app when needed, never by the file itself.
    r.set_manifest(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
</assembly>"#,
    );
    r.compile().expect("resources");
}
