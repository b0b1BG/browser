{ lib
, rustPlatform
, pkg-config
, wrapGAppsHook4
, gtk4
, webkitgtk_6_0
, glib
, glib-networking
, gst_all_1
}:

rustPlatform.buildRustPackage {
  pname = "browser";
  version = "0.1.0";

  src = lib.cleanSourceWith {
    src = ./.;
    filter = path: type:
      let base = baseNameOf path; in
      !(builtins.elem base [ "target" "result" ".direnv" ]) && lib.cleanSourceFilter path type;
  };
  cargoLock.lockFile = ./Cargo.lock;

  nativeBuildInputs = [ pkg-config wrapGAppsHook4 ];
  buildInputs = [ gtk4 webkitgtk_6_0 glib glib-networking ]
    ++ (with gst_all_1; [ gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad ]);

  preFixup = ''
    gappsWrapperArgs+=(--prefix GIO_EXTRA_MODULES : "${glib-networking}/lib/gio/modules")
  '';

  postInstall = ''
    install -Dm644 index.html $out/share/browser/index.html

    install -Dm644 /dev/stdin $out/share/applications/browser.desktop <<EOF
    [Desktop Entry]
    Type=Application
    Name=browser
    Comment=Keyboard-driven WebKitGTK browser
    Exec=browser %U
    Terminal=false
    Categories=Network;WebBrowser;
    MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;
    EOF
  '';

  meta = {
    description = "Keyboard-driven WebKitGTK browser with vertical tabs and Tridactyl bindings";
    mainProgram = "browser";
    platforms = lib.platforms.linux;
  };
}
