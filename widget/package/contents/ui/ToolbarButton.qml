// One button on the note's formatting toolbar. It never takes keyboard focus, so the text box
// keeps its selection while you click it.

import QtQuick
import QtQuick.Controls as QQC2

Item {
    id: button

    property bool checked: false
    property string tip: ""
    default property alias content: holder.data
    signal clicked()

    implicitWidth: 26
    implicitHeight: 26

    Rectangle {
        anchors.fill: parent
        radius: 5
        color: Qt.rgba(0, 0, 0, button.checked ? 0.15 : mouse.containsMouse ? 0.08 : 0)
    }

    Item {
        id: holder
        anchors.fill: parent
    }

    MouseArea {
        id: mouse
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: button.clicked()
    }

    QQC2.ToolTip.visible: mouse.containsMouse && tip !== ""
    QQC2.ToolTip.text: tip
    QQC2.ToolTip.delay: 600
}
