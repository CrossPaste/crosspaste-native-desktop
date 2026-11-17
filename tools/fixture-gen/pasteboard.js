// Reads and writes the macOS general pasteboard as JSON, for the pasteboard fixtures.
//
//   osascript -l JavaScript pasteboard.js backup <file>   save every item's types and data
//   osascript -l JavaScript pasteboard.js set <file>      replace the pasteboard with <file>
//   osascript -l JavaScript pasteboard.js restore <file>  same as set (a backup is a valid input)
//
// The JSON is {"items": [[{"type": "public.html", "data": "<base64>"}, ...], ...]}: one array per
// pasteboard item, in order, each with its types in the order the pasteboard reports them.
ObjC.import('AppKit');
ObjC.import('Foundation');

function read(path) {
    const text = $.NSString.stringWithContentsOfFileEncodingError(path, $.NSUTF8StringEncoding, null);
    return JSON.parse(ObjC.unwrap(text));
}

function write(path, value) {
    $(JSON.stringify(value, null, 2)).writeToFileAtomicallyEncodingError(path, true, $.NSUTF8StringEncoding, null);
}

function backup(path) {
    const pasteboard = $.NSPasteboard.generalPasteboard;
    const items = [];
    const pasteboardItems = pasteboard.pasteboardItems;
    const count = pasteboardItems.isNil() ? 0 : pasteboardItems.count;
    for (let i = 0; i < count; i++) {
        const item = pasteboardItems.objectAtIndex(i);
        const types = item.types;
        const entries = [];
        for (let j = 0; j < types.count; j++) {
            const type = ObjC.unwrap(types.objectAtIndex(j));
            const data = item.dataForType(type);
            if (!data.isNil()) {
                entries.push({ type: type, data: ObjC.unwrap(data.base64EncodedStringWithOptions(0)) });
            }
        }
        items.push(entries);
    }
    write(path, { changeCount: pasteboard.changeCount, items: items });
}

function set(path) {
    const pasteboard = $.NSPasteboard.generalPasteboard;
    const items = read(path).items;
    pasteboard.clearContents;
    const objects = [];
    for (const entries of items) {
        const item = $.NSPasteboardItem.alloc.init;
        for (const entry of entries) {
            const data = $.NSData.alloc.initWithBase64EncodedStringOptions(entry.data, 0);
            item.setDataForType(data, entry.type);
        }
        objects.push(item);
    }
    if (objects.length > 0 && !pasteboard.writeObjects($(objects))) {
        throw new Error('writeObjects failed');
    }
    return String(pasteboard.changeCount);
}

function run(argv) {
    const [mode, path] = argv;
    if (mode === 'backup') return backup(path);
    if (mode === 'set' || mode === 'restore') return set(path);
    throw new Error('usage: pasteboard.js backup|set|restore <file>');
}
