import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ApplicationWindow {
    id: window
    width: 540
    height: 490
    minimumWidth: 360
    minimumHeight: 380
    visible: true
    title: qsTr("键盘按键映射")
    property var keys: mappingStore.keys()
    property var rows: mappingStore.mappings()

    function label(code) {
        const key = keys.find(item => item.code === code)
        return key ? key.label : ""
    }

    function updateRows(next) {
        if (!mappingStore.save(next)) return false
        rows = next
        return true
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 20
        spacing: 12
        RowLayout {
            Label { text: window.title; font.pixelSize: 21; font.bold: true; Layout.fillWidth: true }
            Button { text: qsTr("新增映射"); highlighted: true; onClicked: editor.begin(-1) }
        }
        Label {
            text: qsTr("左边是本地按键，右边是发送到远端的按键。重新连接串流后生效。")
            wrapMode: Text.Wrap
            Layout.fillWidth: true
        }
        Frame {
            Layout.fillHeight: true
            Layout.fillWidth: true
            ListView {
                anchors.fill: parent
                clip: true
                model: window.rows
                spacing: 4
                delegate: ItemDelegate {
                    required property var modelData
                    required property int index
                    width: ListView.view.width
                    text: window.label(modelData.from) + "     →     " + window.label(modelData.to)
                    onClicked: editor.begin(index)
                }
                ScrollBar.vertical: ScrollBar {}
                Label {
                    anchors.centerIn: parent
                    visible: window.rows.length === 0
                    text: qsTr("还没有映射")
                }
            }
        }
    }

    Dialog {
        id: editor
        anchors.centerIn: parent
        width: Math.min(window.width - 32, 460)
        modal: true
        title: rowIndex < 0 ? qsTr("新增映射") : qsTr("编辑映射")
        property int rowIndex: -1
        property int fromCode: 0
        property int toCode: 0

        function begin(index) {
            rowIndex = index
            error.text = ""
            sourceSearch.clear()
            targetSearch.clear()
            fromCode = index < 0 ? 0 : window.rows[index].from
            toCode = index < 0 ? 0 : window.rows[index].to
            open()
        }

        contentItem: ColumnLayout {
            spacing: 8
            Label { text: qsTr("本地按键") }
            TextField {
                id: sourceSearch
                placeholderText: qsTr("搜索按键")
                Layout.fillWidth: true
            }
            ComboBox {
                id: sourceKey
                Layout.fillWidth: true
                textRole: "label"
                valueRole: "code"
                model: window.keys.filter(key => key.label.toLowerCase().includes(sourceSearch.text.trim().toLowerCase()))
                currentIndex: model.findIndex(key => key.code === editor.fromCode)
                displayText: window.label(editor.fromCode) || qsTr("选择按键")
                onActivated: index => { editor.fromCode = valueAt(index) }
            }
            Label { text: qsTr("远端按键") }
            TextField {
                id: targetSearch
                placeholderText: qsTr("搜索按键")
                Layout.fillWidth: true
            }
            ComboBox {
                id: targetKey
                Layout.fillWidth: true
                textRole: "label"
                valueRole: "code"
                model: window.keys.filter(key => key.label.toLowerCase().includes(targetSearch.text.trim().toLowerCase()))
                currentIndex: model.findIndex(key => key.code === editor.toCode)
                displayText: window.label(editor.toCode) || qsTr("选择按键")
                onActivated: index => { editor.toCode = valueAt(index) }
            }
            Label { id: error; wrapMode: Text.Wrap; Layout.fillWidth: true }
            RowLayout {
                Layout.fillWidth: true
                Button {
                    visible: editor.rowIndex >= 0
                    text: qsTr("删除")
                    onClicked: {
                        const next = window.rows.slice()
                        next.splice(editor.rowIndex, 1)
                        if (window.updateRows(next)) editor.close()
                        else error.text = qsTr("无法保存设置")
                    }
                }
                Item { Layout.fillWidth: true }
                Button { text: qsTr("取消"); onClicked: editor.close() }
                Button {
                    text: qsTr("保存")
                    highlighted: true
                    onClicked: {
                        const from = editor.fromCode
                        const to = editor.toCode
                        if (!from || !to || from === to) {
                            error.text = qsTr("请选择两个不同的按键")
                            return
                        }
                        const next = window.rows.slice()
                        if (next.some((row, index) => index !== editor.rowIndex && row.from === from)) {
                            error.text = qsTr("这个本地按键已有映射，请编辑对应行")
                            return
                        }
                        const row = {from, to}
                        if (editor.rowIndex < 0) next.push(row)
                        else next[editor.rowIndex] = row
                        if (window.updateRows(next)) editor.close()
                        else error.text = qsTr("无法保存设置")
                    }
                }
            }
        }
    }
}
