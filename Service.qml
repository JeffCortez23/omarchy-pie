import QtQuick
import Quickshell

Item {
  id: root

  property var shell: null
  property var manifest: null

  readonly property string sourceDir: {
    if (manifest && manifest.__sourceDir)
      return String(manifest.__sourceDir).replace(/\/$/, "")
    var url = String(Qt.resolvedUrl("."))
    var p = url.indexOf("file://") === 0 ? url.substring(7) : url
    return p.replace(/\/$/, "")
  }

  Component.onCompleted: {
    // Install ~/.local/bin/omarchy-pie symlink and native Folio right-click plugin
    // directly via the Rust binary with zero shell interpolation.
    var binPath = root.sourceDir + "/bin/omarchy-pie"
    Quickshell.execDetached([binPath, "install-hooks", root.sourceDir])
  }
}
