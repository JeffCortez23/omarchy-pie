import Quickshell
import Quickshell.Io
import Quickshell.Wayland
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

Item {
  id: root

  property string omarchyPath: Quickshell.env("OMARCHY_PATH")
  property string homePath: Quickshell.env("HOME")
  property var shell: null
  property var manifest: null

  Commons.Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  property bool opened: false
  property int hoveredIndex: -1
  property bool pointerPressed: false
  property real pressStartX: 0
  property real pressStartY: 0
  property real wheelScale: 0.96
  property real wheelOpacity: 0.0

  // Target context (supports single file, folder, or multi-file batch selection)
  property var filePaths: []
  property string filePath: ""
  property string fileName: ""
  property int fileCount: 1
  property string fileSize: ""
  property string fileKind: ""
  property string fileIcon: "󰈔"
  property bool isImage: false
  property string dimensions: ""
  property var rootSlices: []
  property var slices: []
  property bool inSubMenu: false
  property string subMenuTitle: ""

  // Cursor & responsive scaling via Omarchy Style tokens
  property int cursorX: 960
  property int cursorY: 540
  property int monitorWidth: 1920
  property int monitorHeight: 1080
  readonly property int wheelSize: Style.space(484)
  readonly property int outerRadius: Style.space(212)
  readonly property int innerRadius: Style.space(86)
  readonly property int outerHitPad: Style.space(56)

  // QR Share Mode state
  property bool qrMode: false
  property bool qrLoading: false
  property bool qrIsLocal: false
  property string qrUrl: ""
  property string qrSvgPath: ""
  property string qrSubtitle: ""
  property int qrRemainingSecs: 0
  property bool qrCopied: false

  // Omarchy theme surfaces (live-reactive on theme change)
  property color bgColor: Commons.Color.menu.background
  property color fgColor: Commons.Color.menu.text
  property color borderColor: Commons.Color.menu.border
  property color accentColor: Commons.Color.accent
  property color urgentColor: Commons.Color.urgent
  property color mutedColor: Commons.Color.muted
  property color selectedBg: Commons.Color.menu.selectedBackground
  property color selectedFg: Commons.Color.menu.selectedText
  property color scrimColor: Commons.Color.menu.scrim
  property string fontFamily: Style.font.menuFamily

  onBgColorChanged: pieCanvas.requestPaint()
  onFgColorChanged: pieCanvas.requestPaint()
  onAccentColorChanged: pieCanvas.requestPaint()
  onBorderColorChanged: pieCanvas.requestPaint()
  onHoveredIndexChanged: pieCanvas.requestPaint()
  onSlicesChanged: pieCanvas.requestPaint()
  onInSubMenuChanged: pieCanvas.requestPaint()

  Timer {
    id: qrCountdown
    interval: 1000
    repeat: true
    running: root.opened && root.qrMode && root.qrIsLocal && !root.qrLoading && root.qrRemainingSecs > 0
    onTriggered: {
      if (root.qrRemainingSecs > 0) root.qrRemainingSecs -= 1
    }
  }

  Timer {
    id: copiedResetTimer
    interval: 1500
    repeat: false
    onTriggered: root.qrCopied = false
  }

  function formatCountdown(secs) {
    var m = Math.floor(secs / 60)
    var s = secs % 60
    return m + ":" + (s < 10 ? "0" : "") + s
  }

  function toSafeLocalFileUrl(pathStr) {
    var p = String(pathStr || "")
    if (p.length === 0 || p.charAt(0) !== "/" || p.indexOf("..") !== -1)
      return ""
    return "file://" + encodeURI(p).replace(/#/g, "%23").replace(/\?/g, "%3F")
  }

  function isSafeQrSvgPath(pathStr) {
    var p = String(pathStr || "")
    if (p.length === 0 || p.charAt(0) !== "/" || p.indexOf("..") !== -1)
      return false
    if (p.slice(-4).toLowerCase() !== ".svg")
      return false
    return p.indexOf("/omarchy-pie") !== -1
  }

  function boundedText(value, maxLen) {
    var s = String(value || "")
    return s.length > maxLen ? s.slice(0, maxLen) : s
  }

  function resolveBinaryPath() {
    if (root.manifest && root.manifest.__sourceDir) {
      return String(root.manifest.__sourceDir).replace(/\/$/, "") + "/bin/omarchy-pie"
    }
    return root.homePath + "/.local/bin/omarchy-pie"
  }

  function open(payloadJson) {
    root.qrMode = false
    root.qrLoading = false
    root.qrIsLocal = false
    root.qrUrl = ""
    root.qrSvgPath = ""
    root.qrRemainingSecs = 0
    root.qrCopied = false
    root.hoveredIndex = -1
    root.pointerPressed = false
    root.inSubMenu = false
    root.subMenuTitle = ""
    root.wheelScale = 0.96
    root.wheelOpacity = 0.0

    if (payloadJson && typeof payloadJson === "string" && payloadJson.length > 2) {
      try {
        var data = JSON.parse(payloadJson)
        root.filePaths = Array.isArray(data.file_paths) && data.file_paths.length > 0
          ? data.file_paths.slice(0, 500).map(function(p) { return String(p) })
          : (data.file_path ? [String(data.file_path)] : [])
        root.filePath = String(data.file_path || (root.filePaths[0] || ""))
        root.fileName = root.boundedText(data.file_name || strings.t("hub.fileFallback"), 256)
        root.fileCount = Math.min(500, Math.max(1, Number(data.file_count) || root.filePaths.length || 1))
        root.fileSize = root.boundedText(data.file_size || "", 64)
        root.fileKind = root.boundedText(data.file_kind || strings.t("hub.kindFallback"), 64)
        root.fileIcon = root.boundedText(data.file_icon || "󰈔", 16)
        root.isImage = Boolean(data.is_image) && root.fileCount === 1
        root.dimensions = root.boundedText(data.dimensions || "", 64)
        root.cursorX = Number(data.cursor_x) || 960
        root.cursorY = Number(data.cursor_y) || 540
        root.monitorWidth = Number(data.monitor_width) || 1920
        root.monitorHeight = Number(data.monitor_height) || 1080
        root.rootSlices = Array.isArray(data.slices) ? data.slices.slice(0, 12) : []
        root.slices = root.rootSlices
      } catch (e) {
        console.warn("omarchy-pie: failed to parse payload:", e)
      }
    }

    root.opened = true
    root.wheelScale = 1.0
    root.wheelOpacity = 1.0
    pieCanvas.requestPaint()
    Qt.callLater(function() { keyCatcher.forceActiveFocus() })
  }

  function pulseTransition() {
    root.wheelScale = 0.97
    Qt.callLater(function() { root.wheelScale = 1.0 })
  }

  function goBack() {
    if (root.inSubMenu) {
      root.inSubMenu = false
      root.subMenuTitle = ""
      root.slices = root.rootSlices
      root.hoveredIndex = -1
      root.pulseTransition()
      pieCanvas.requestPaint()
      return true
    }
    return false
  }

  function stopLocalShareIfNeeded() {
    if (root.qrIsLocal) {
      Quickshell.execDetached([root.resolveBinaryPath(), "stop-share"])
      root.qrIsLocal = false
    }
  }

  function close() {
    root.stopLocalShareIfNeeded()
    root.opened = false
    root.qrMode = false
    root.qrLoading = false
    root.inSubMenu = false
    root.pointerPressed = false
  }

  function dismiss() {
    root.close()
    if (root.shell && typeof root.shell.hide === "function") {
      root.shell.hide((root.manifest && root.manifest.id) || "io.github.jeffcortez23.omarchy-pie")
    }
  }

  function toggle(payloadJson) {
    if (root.opened) root.dismiss()
    else root.open(payloadJson || "{}")
  }

  function showQr(argJson) {
    try {
      var info = JSON.parse(argJson)
      var rawUrl = root.boundedText(info.url || "", 512)
      var validUrl = (rawUrl.indexOf("http://") === 0 || rawUrl.indexOf("https://") === 0) ? rawUrl : ""
      var rawQrPath = String(info.qrPath || "")
      root.qrUrl = validUrl
      root.qrSvgPath = root.isSafeQrSvgPath(rawQrPath) ? rawQrPath : ""
      root.qrSubtitle = root.boundedText(info.subtitle || strings.t("qr.scanDefault"), 160)
      root.qrRemainingSecs = Math.min(3600, Math.max(0, Number(info.expiresSecs) || 0))
      root.qrIsLocal = Boolean(info.isLocal)
      root.qrLoading = false
      root.qrMode = true
      root.qrCopied = false
    } catch (e) {
      console.warn("omarchy-pie: showQr parse error:", e)
    }
    return "ok"
  }

  function triggerSlice(index) {
    if (index < 0 || index >= root.slices.length) return
    var s = root.slices[index]
    if (!s || !s.id) return

    // Sub-menu navigation
    if (Array.isArray(s.sub_slices) && s.sub_slices.length > 0) {
      root.subMenuTitle = String(s.label || "").replace(" ▸", "")
      root.slices = s.sub_slices
      root.inSubMenu = true
      root.hoveredIndex = -1
      root.pulseTransition()
      pieCanvas.requestPaint()
      return
    }

    var binPath = root.resolveBinaryPath()
    var actionId = String(s.id)
    var targets = root.filePaths.length > 0 ? root.filePaths : (root.filePath ? [root.filePath] : [])
    if (targets.length === 0) {
      root.dismiss()
      return
    }

    var cmdArgs = [binPath, "exec", actionId].concat(targets)

    if (actionId === "share_qr" || actionId === "upload_0x0") {
      root.qrMode = true
      root.qrLoading = true
      root.qrIsLocal = (actionId === "share_qr")
      root.qrSubtitle = strings.t("qr.preparing")
      root.qrUrl = ""
      root.qrSvgPath = ""
      Quickshell.execDetached(cmdArgs)
    } else {
      root.dismiss()
      Quickshell.execDetached(cmdArgs)
    }
  }

  function sliceCenterAngleRad(i, count) {
    var step = (Math.PI * 2) / Math.max(1, count)
    return (-Math.PI / 2) + i * step
  }

  function updateHoverFromPoint(mx, my) {
    if (root.qrMode || root.slices.length === 0) return
    var cx = wheelContainer.width / 2
    var cy = wheelContainer.height / 2
    var dx = mx - cx
    var dy = my - cy
    var dist = Math.sqrt(dx * dx + dy * dy)

    // Inside center deadzone OR outside generous Fitts rim => clear selection
    if (dist < root.innerRadius - Style.space(6) || dist > root.outerRadius + root.outerHitPad) {
      if (root.hoveredIndex !== -1) root.hoveredIndex = -1
      return
    }

    var count = root.slices.length
    var step = (Math.PI * 2) / count
    var angle = Math.atan2(dy, dx) - (-Math.PI / 2) + (step / 2)
    while (angle < 0) angle += Math.PI * 2
    while (angle >= Math.PI * 2) angle -= Math.PI * 2

    var idx = Math.floor(angle / step) % count
    if (idx !== root.hoveredIndex) {
      root.hoveredIndex = idx
    }
  }

  function stepHover(delta) {
    if (root.qrMode || root.slices.length === 0) return
    if (root.hoveredIndex < 0) {
      root.hoveredIndex = delta > 0 ? 0 : root.slices.length - 1
    } else {
      root.hoveredIndex = (root.hoveredIndex + delta + root.slices.length) % root.slices.length
    }
  }

  PanelWindow {
    id: panel
    visible: root.opened
    anchors { top: true; bottom: true; left: true; right: true }
    color: "transparent"
    WlrLayershell.namespace: "omarchy-pie"
    WlrLayershell.layer: WlrLayer.Overlay
    WlrLayershell.keyboardFocus: WlrKeyboardFocus.Exclusive
    exclusionMode: ExclusionMode.Ignore

    Rectangle {
      anchors.fill: parent
      color: root.scrimColor
      opacity: root.opened ? 0.52 : 0.0
      Behavior on opacity {
        NumberAnimation { duration: Style.duration(140); easing.type: Easing.OutCubic }
      }
    }

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      acceptedButtons: Qt.LeftButton | Qt.RightButton

      onPositionChanged: function(mouse) {
        var localPt = mapToItem(wheelContainer, mouse.x, mouse.y)
        root.updateHoverFromPoint(localPt.x, localPt.y)
      }

      onWheel: function(wheel) {
        if (root.qrMode) return
        if (wheel.angleDelta.y > 0) root.stepHover(-1)
        else if (wheel.angleDelta.y < 0) root.stepHover(1)
        wheel.accepted = true
      }

      onPressed: function(mouse) {
        if (mouse.button === Qt.LeftButton) {
          root.pointerPressed = true
          root.pressStartX = mouse.x
          root.pressStartY = mouse.y
        }
      }

      onReleased: function(mouse) {
        if (mouse.button === Qt.RightButton) {
          if (root.qrMode) {
            root.dismiss()
          } else if (!root.goBack()) {
            root.dismiss()
          }
          return
        }

        if (mouse.button !== Qt.LeftButton) return
        var wasPressed = root.pointerPressed
        root.pointerPressed = false

        if (root.qrMode) {
          var qrPt = mapToItem(qrCard, mouse.x, mouse.y)
          if (qrPt.x < 0 || qrPt.y < 0 || qrPt.x > qrCard.width || qrPt.y > qrCard.height) {
            root.dismiss()
          }
          return
        }

        var localPt = mapToItem(wheelContainer, mouse.x, mouse.y)
        root.updateHoverFromPoint(localPt.x, localPt.y)

        if (root.hoveredIndex >= 0) {
          // Works for both standard hover-click AND press-drag-release marking gesture
          root.triggerSlice(root.hoveredIndex)
          return
        }

        var dx = localPt.x - wheelContainer.width / 2
        var dy = localPt.y - wheelContainer.height / 2
        var dist = Math.sqrt(dx * dx + dy * dy)
        if (dist < root.innerRadius && root.inSubMenu) {
          root.goBack()
        } else if (wasPressed) {
          root.dismiss()
        }
      }
    }

    Item {
      id: keyCatcher
      anchors.fill: parent
      focus: true

      Keys.priority: Keys.BeforeItem
      Keys.onPressed: function(event) {
        if (event.key === Qt.Key_Escape) {
          if (root.qrMode) root.dismiss()
          else if (!root.goBack()) root.dismiss()
          event.accepted = true
        } else if (event.key === Qt.Key_Backspace) {
          if (!root.qrMode) root.goBack()
          event.accepted = true
        } else if (event.key === Qt.Key_Q) {
          root.dismiss()
          event.accepted = true
        } else if (!root.qrMode && event.key >= Qt.Key_1 && event.key <= Qt.Key_8) {
          var idx = event.key - Qt.Key_1
          if (idx < root.slices.length) {
            root.hoveredIndex = idx
            root.triggerSlice(idx)
          }
          event.accepted = true
        } else if (!root.qrMode && (event.key === Qt.Key_Right || event.key === Qt.Key_Down || event.key === Qt.Key_Tab || event.key === Qt.Key_J || event.key === Qt.Key_L)) {
          root.stepHover(1)
          event.accepted = true
        } else if (!root.qrMode && (event.key === Qt.Key_Left || event.key === Qt.Key_Up || event.key === Qt.Key_Backtab || event.key === Qt.Key_K || event.key === Qt.Key_H)) {
          root.stepHover(-1)
          event.accepted = true
        } else if (!root.qrMode && (event.key === Qt.Key_Return || event.key === Qt.Key_Enter || event.key === Qt.Key_Space)) {
          if (root.hoveredIndex >= 0) {
            root.triggerSlice(root.hoveredIndex)
          }
          event.accepted = true
        }
      }
    }

    // Radial Wheel Container centered at cursor (clamped to active monitor)
    Item {
      id: wheelContainer
      width: root.wheelSize
      height: root.wheelSize
      visible: !root.qrMode
      scale: root.wheelScale
      opacity: root.wheelOpacity

      Behavior on scale {
        NumberAnimation {
          duration: Style.duration(160)
          easing.type: Easing.Bezier
          easing.bezierCurve: Style.easeOut
        }
      }
      Behavior on opacity {
        NumberAnimation {
          duration: Style.duration(140)
          easing.type: Easing.OutCubic
        }
      }

      readonly property int margin: Style.space(24)
      readonly property int bottomReserve: Style.space(48)
      x: Math.max(margin, Math.min(panel.width - width - margin, root.cursorX - width / 2))
      y: Math.max(margin, Math.min(panel.height - height - bottomReserve, root.cursorY - height / 2))

      Canvas {
        id: pieCanvas
        anchors.fill: parent
        antialiasing: true
        renderStrategy: Canvas.Threaded

        onPaint: {
          var ctx = getContext("2d")
          ctx.clearRect(0, 0, width, height)

          var count = root.slices.length
          if (count === 0) return

          var cx = width / 2
          var cy = height / 2
          var step = (Math.PI * 2) / count
          var gapAngle = count > 6 ? 0.036 : 0.044

          // Subtle ambient outer ring
          ctx.beginPath()
          ctx.arc(cx, cy, root.outerRadius + Style.space(9), 0, Math.PI * 2)
          ctx.strokeStyle = Qt.rgba(root.borderColor.r, root.borderColor.g, root.borderColor.b, 0.14)
          ctx.lineWidth = 1.25
          ctx.stroke()

          for (var i = 0; i < count; i++) {
            var isHovered = (i === root.hoveredIndex)
            var centerAng = (-Math.PI / 2) + i * step
            var startAng = centerAng - (step / 2) + (gapAngle / 2)
            var endAng = centerAng + (step / 2) - (gapAngle / 2)

            var rIn = isHovered ? root.innerRadius - Style.space(3) : root.innerRadius
            var rOut = isHovered ? root.outerRadius + Style.space(8) : root.outerRadius

            ctx.beginPath()
            ctx.arc(cx, cy, rOut, startAng, endAng, false)
            ctx.arc(cx, cy, rIn, endAng, startAng, true)
            ctx.closePath()

            if (isHovered) {
              ctx.fillStyle = Qt.rgba(root.accentColor.r, root.accentColor.g, root.accentColor.b, 0.24)
              ctx.strokeStyle = Qt.rgba(root.accentColor.r, root.accentColor.g, root.accentColor.b, 0.95)
              ctx.lineWidth = 2.2
            } else {
              ctx.fillStyle = Qt.rgba(root.bgColor.r, root.bgColor.g, root.bgColor.b, 0.93)
              ctx.strokeStyle = Qt.rgba(root.borderColor.r, root.borderColor.g, root.borderColor.b, 0.34)
              ctx.lineWidth = 1.25
            }

            ctx.fill()
            ctx.stroke()

            // Crisp outer rim accent indicator on active slice
            if (isHovered) {
              ctx.beginPath()
              ctx.arc(cx, cy, rOut + Style.space(4), startAng + 0.05, endAng - 0.05, false)
              ctx.strokeStyle = Qt.rgba(root.accentColor.r, root.accentColor.g, root.accentColor.b, 0.72)
              ctx.lineWidth = 2.5
              ctx.stroke()
            }
          }

          // Directional indicator wedge on hub rim pointing at active slice
          if (root.hoveredIndex >= 0 && root.hoveredIndex < count) {
            var activeAng = (-Math.PI / 2) + root.hoveredIndex * step
            var arcSpan = 0.24
            ctx.beginPath()
            ctx.arc(cx, cy, root.innerRadius - Style.space(7), activeAng - arcSpan, activeAng + arcSpan, false)
            ctx.strokeStyle = root.accentColor
            ctx.lineWidth = 3.0
            ctx.stroke()
          }
        }
      }

      // Slice Icons + Labels + Hotkey Badges
      Repeater {
        model: root.slices.length

        delegate: Item {
          required property int index
          readonly property var sliceData: root.slices[index] || ({})
          readonly property bool isHovered: index === root.hoveredIndex
          readonly property real angle: root.sliceCenterAngleRad(index, root.slices.length)
          readonly property real midRadius: (root.innerRadius + root.outerRadius) / 2 + (isHovered ? Style.space(4) : 0)

          width: Style.space(112)
          height: Style.space(70)
          x: (wheelContainer.width / 2) + Math.cos(angle) * midRadius - width / 2
          y: (wheelContainer.height / 2) + Math.sin(angle) * midRadius - height / 2

          Behavior on x { NumberAnimation { duration: Style.duration(90); easing.type: Easing.OutCubic } }
          Behavior on y { NumberAnimation { duration: Style.duration(90); easing.type: Easing.OutCubic } }

          Column {
            anchors.centerIn: parent
            spacing: Style.space(3)

            Text {
              anchors.horizontalCenter: parent.horizontalCenter
              textFormat: Text.PlainText
              text: String(sliceData.icon || "󰒓")
              font.family: root.fontFamily
              font.pixelSize: isHovered ? Style.font.display : Style.space(21)
              color: isHovered ? root.accentColor : root.fgColor
              horizontalAlignment: Text.AlignHCenter
            }

            Text {
              anchors.horizontalCenter: parent.horizontalCenter
              width: Style.space(106)
              textFormat: Text.PlainText
              text: String(sliceData.label || "")
              font.family: root.fontFamily
              font.pixelSize: Style.font.body
              font.bold: isHovered
              color: isHovered ? root.fgColor : Qt.rgba(root.fgColor.r, root.fgColor.g, root.fgColor.b, 0.88)
              elide: Text.ElideRight
              horizontalAlignment: Text.AlignHCenter
            }

            Rectangle {
              anchors.horizontalCenter: parent.horizontalCenter
              width: Style.space(18)
              height: Style.space(15)
              radius: Style.space(4)
              color: isHovered
                ? Qt.rgba(root.accentColor.r, root.accentColor.g, root.accentColor.b, 0.34)
                : Qt.rgba(root.fgColor.r, root.fgColor.g, root.fgColor.b, 0.08)

              Text {
                anchors.centerIn: parent
                textFormat: Text.PlainText
                text: String(index + 1)
                font.family: root.fontFamily
                font.pixelSize: Style.font.caption - 1
                font.bold: isHovered
                color: isHovered ? root.fgColor : root.mutedColor
              }
            }
          }
        }
      }

      // Center Hub: Live Image Thumbnail / Batch Badge / Hovered Action Details / Submenu Back
      Rectangle {
        id: centerHub
        width: (root.innerRadius - Style.space(9)) * 2
        height: (root.innerRadius - Style.space(9)) * 2
        radius: width / 2
        anchors.centerIn: parent
        color: Qt.rgba(root.bgColor.r, root.bgColor.g, root.bgColor.b, 0.97)
        border.width: 2
        border.color: root.hoveredIndex >= 0 || root.inSubMenu
          ? root.accentColor
          : Qt.rgba(root.borderColor.r, root.borderColor.g, root.borderColor.b, 0.45)

        Column {
          anchors.centerIn: parent
          width: parent.width - Style.space(24)
          spacing: Style.space(4)

          // Crisp live image thumbnail when idle on a single image target
          Rectangle {
            anchors.horizontalCenter: parent.horizontalCenter
            visible: root.isImage && root.filePath !== "" && root.hoveredIndex < 0 && !root.inSubMenu
            width: Style.space(52)
            height: Style.space(36)
            radius: Style.space(6)
            color: Qt.rgba(root.bgColor.r, root.bgColor.g, root.bgColor.b, 1.0)
            border.width: 1
            border.color: Qt.rgba(root.accentColor.r, root.accentColor.g, root.accentColor.b, 0.65)
            clip: true

            Image {
              anchors.fill: parent
              anchors.margins: 1
              source: root.isImage ? root.toSafeLocalFileUrl(root.filePath) : ""
              fillMode: Image.PreserveAspectCrop
              asynchronous: true
              cache: false
              sourceSize: Qt.size(140, 100)
            }
          }

          Text {
            anchors.horizontalCenter: parent.horizontalCenter
            visible: !(root.isImage && root.filePath !== "" && root.hoveredIndex < 0 && !root.inSubMenu)
            textFormat: Text.PlainText
            text: root.hoveredIndex >= 0 && root.slices[root.hoveredIndex]
              ? String(root.slices[root.hoveredIndex].icon || "󰒓")
              : (root.inSubMenu ? "󰁍" : root.fileIcon)
            font.family: root.fontFamily
            font.pixelSize: Style.font.display
            color: root.accentColor
            horizontalAlignment: Text.AlignHCenter
          }

          Text {
            width: parent.width
            textFormat: Text.PlainText
            text: root.hoveredIndex >= 0 && root.slices[root.hoveredIndex]
              ? String(root.slices[root.hoveredIndex].label || "")
              : (root.inSubMenu ? root.subMenuTitle : root.fileName)
            font.family: root.fontFamily
            font.pixelSize: Style.font.body
            font.bold: true
            color: root.fgColor
            elide: Text.ElideMiddle
            horizontalAlignment: Text.AlignHCenter
          }

          Text {
            width: parent.width
            textFormat: Text.PlainText
            text: root.hoveredIndex >= 0 && root.slices[root.hoveredIndex]
              ? String(root.slices[root.hoveredIndex].subtitle || "")
              : (root.inSubMenu
                  ? strings.t("hub.backHint")
                  : (root.dimensions
                      ? (root.dimensions + " • " + root.fileSize)
                      : (root.fileKind + " • " + root.fileSize)))
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            color: root.hoveredIndex >= 0 ? Qt.rgba(root.fgColor.r, root.fgColor.g, root.fgColor.b, 0.85) : root.mutedColor
            wrapMode: Text.WordWrap
            maximumLineCount: 2
            elide: Text.ElideRight
            horizontalAlignment: Text.AlignHCenter
          }
        }
      }
    }

    // Keyboard & gesture hint pill clamped cleanly inside the screen below (or above) the wheel
    Rectangle {
      id: hintPill
      visible: !root.qrMode
      height: Style.space(26)
      width: Math.min(panel.width - Style.space(32), hintLabel.implicitWidth + Style.space(24))
      radius: height / 2
      x: Math.max(Style.space(16), Math.min(panel.width - width - Style.space(16), wheelContainer.x + (wheelContainer.width - width) / 2))
      y: Math.min(panel.height - height - Style.space(14), wheelContainer.y + wheelContainer.height + Style.space(8))
      color: Qt.rgba(root.bgColor.r, root.bgColor.g, root.bgColor.b, 0.90)
      border.width: 1
      border.color: Qt.rgba(root.borderColor.r, root.borderColor.g, root.borderColor.b, 0.30)
      opacity: root.wheelOpacity

      Behavior on opacity {
        NumberAnimation { duration: Style.duration(140); easing.type: Easing.OutCubic }
      }

      Text {
        id: hintLabel
        anchors.centerIn: parent
        textFormat: Text.PlainText
        text: root.inSubMenu ? strings.t("hint.submenu") : strings.t("hint.bar")
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
        color: root.mutedColor
      }
    }

    // QR Code / Instant Share Card
    Rectangle {
      id: qrCard
      visible: root.qrMode
      width: Style.space(336)
      height: Style.space(410)
      radius: Math.max(Style.space(12), Style.cornerRadius)
      anchors.centerIn: parent
      color: Qt.rgba(root.bgColor.r, root.bgColor.g, root.bgColor.b, 0.97)
      border.width: 2
      border.color: root.accentColor

      Column {
        anchors.fill: parent
        anchors.margins: Style.space(20)
        spacing: Style.space(10)

        Text {
          width: parent.width
          textFormat: Text.PlainText
          text: root.fileName
          font.family: root.fontFamily
          font.pixelSize: Style.font.title
          font.bold: true
          color: root.fgColor
          elide: Text.ElideMiddle
          horizontalAlignment: Text.AlignHCenter
        }

        Rectangle {
          width: Style.space(212)
          height: Style.space(212)
          radius: Style.space(10)
          anchors.horizontalCenter: parent.horizontalCenter
          color: "#ffffff"

          Image {
            anchors.fill: parent
            anchors.margins: Style.space(10)
            visible: !root.qrLoading && root.qrSvgPath !== ""
            source: root.isSafeQrSvgPath(root.qrSvgPath) ? root.toSafeLocalFileUrl(root.qrSvgPath) : ""
            fillMode: Image.PreserveAspectFit
            cache: false
          }

          Text {
            anchors.centerIn: parent
            visible: root.qrLoading
            textFormat: Text.PlainText
            text: "󰐲\n" + strings.t("qr.generating")
            font.family: root.fontFamily
            font.pixelSize: Style.font.title
            color: "#111318"
            horizontalAlignment: Text.AlignHCenter
          }
        }

        Text {
          width: parent.width
          textFormat: Text.PlainText
          text: root.qrSubtitle
          font.family: root.fontFamily
          font.pixelSize: Style.font.bodySmall
          color: root.accentColor
          horizontalAlignment: Text.AlignHCenter
          elide: Text.ElideRight
        }

        Text {
          width: parent.width
          textFormat: Text.PlainText
          text: root.qrUrl || strings.t("qr.listening")
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          color: root.mutedColor
          horizontalAlignment: Text.AlignHCenter
          elide: Text.ElideMiddle
        }

        Text {
          width: parent.width
          visible: root.qrIsLocal && !root.qrLoading
          textFormat: Text.PlainText
          text: root.qrRemainingSecs > 0
            ? strings.t("qr.expiresIn").arg(root.formatCountdown(root.qrRemainingSecs))
            : strings.t("qr.expired")
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          color: root.qrRemainingSecs > 60 ? root.mutedColor : root.urgentColor
          horizontalAlignment: Text.AlignHCenter
        }

        Row {
          anchors.horizontalCenter: parent.horizontalCenter
          spacing: Style.space(10)

          Rectangle {
            visible: root.qrUrl !== ""
            width: Style.space(116)
            height: Style.space(30)
            radius: Style.space(6)
            color: Qt.rgba(root.fgColor.r, root.fgColor.g, root.fgColor.b, 0.10)
            border.width: 1
            border.color: Qt.rgba(root.borderColor.r, root.borderColor.g, root.borderColor.b, 0.45)

            Text {
              anchors.centerIn: parent
              textFormat: Text.PlainText
              text: root.qrCopied ? strings.t("qr.copied") : strings.t("qr.copyUrl")
              font.family: root.fontFamily
              font.pixelSize: Style.font.bodySmall
              color: root.qrCopied ? root.accentColor : root.fgColor
            }

            MouseArea {
              anchors.fill: parent
              cursorShape: Qt.PointingHandCursor
              onClicked: {
                Quickshell.execDetached(["wl-copy", "--", root.qrUrl])
                root.qrCopied = true
                copiedResetTimer.restart()
              }
            }
          }

          Rectangle {
            width: Style.space(146)
            height: Style.space(30)
            radius: Style.space(6)
            color: Qt.rgba(root.accentColor.r, root.accentColor.g, root.accentColor.b, 0.18)
            border.width: 1
            border.color: root.accentColor

            Text {
              anchors.centerIn: parent
              textFormat: Text.PlainText
              text: root.qrIsLocal ? strings.t("qr.stopClose") : strings.t("qr.close")
              font.family: root.fontFamily
              font.pixelSize: Style.font.bodySmall
              color: root.fgColor
            }

            MouseArea {
              anchors.fill: parent
              cursorShape: Qt.PointingHandCursor
              onClicked: root.dismiss()
            }
          }
        }
      }
    }
  }
}
