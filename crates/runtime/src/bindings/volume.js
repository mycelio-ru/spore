((checkVolume, checkPath, listPaths, readFile, writeFile) => {
    function file(id, path) {
        return Object.freeze({
            path,
            read: () => readFile(id, path, false),
            write: async bytes => writeFile(id, path, bytes),
            readText: () => readFile(id, path, true),
        });
    }

    return {
        get(id) {
            checkVolume(id);
            return {
                get(path) {
                    checkPath(path);
                    return file(id, path);
                },
                async list({ filter = () => true } = {}) {
                    if (typeof filter !== "function") throw new TypeError("expected a file filter");
                    const result = [];
                    for (const path of await listPaths(id)) {
                        const entry = file(id, path);
                        const include = filter(entry);
                        if (typeof include !== "boolean") throw new TypeError("expected a boolean filter result");
                        if (include) result.push(entry);
                    }
                    return result;
                },
            };
        },
    };
})
