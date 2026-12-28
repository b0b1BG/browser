{ pkgs ? import <nixpkgs> { } }:

pkgs.mkShell {
  nativeBuildInputs = with pkgs; [
    rustc
    cargo
    pkg-config
  ];

  buildInputs = with pkgs; [
    gtk4
    webkitgtk_6_0
    glib
    glib-networking
    # Media: see package.nix. The setup hook exports GST_PLUGIN_SYSTEM_PATH_1_0.
    gst_all_1.gstreamer
    gst_all_1.gst-plugins-base
    gst_all_1.gst-plugins-good
    gst_all_1.gst-plugins-bad
  ];

  # TLS for WebKit's soup session.
  GIO_EXTRA_MODULES = "${pkgs.glib-networking}/lib/gio/modules";
}
