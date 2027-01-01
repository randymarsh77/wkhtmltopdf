// Posts a form, for WebKitGTK: see `Requests::form_script`.  It runs in an empty page
// that has the URL of the one to load, so that the server sees a form of its own.
(url, fields) => {
    const decode = text => Uint8Array.from(atob(text), c => c.charCodeAt(0));
    const form = document.createElement('form');
    form.method = 'post';
    form.action = url;
    form.acceptCharset = 'utf-8';
    if (fields.some(([, , file]) => file !== null)) {
        form.enctype = 'multipart/form-data';
    }
    for (const [name, value, file] of fields) {
        const input = document.createElement('input');
        input.name = name;
        if (file === null) {
            input.type = 'hidden';
            input.value = new TextDecoder().decode(decode(value));
        } else {
            input.type = 'file';
            const files = new DataTransfer();
            files.items.add(new File([decode(value)], file));
            input.files = files.files;
        }
        form.append(input);
    }
    (document.body || document.documentElement).append(form);
    // A field can have the name `submit`.
    HTMLFormElement.prototype.submit.call(form);
}
