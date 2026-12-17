(pairs, headers) => {
    const key = name => headers ? name.toLowerCase() : name;
    return Object.freeze({
        get(name) {
            return pairs.find(([field]) => key(field) === key(name))?.[1];
        },
        getAll(name) {
            return pairs.filter(([field]) => key(field) === key(name)).map(([, value]) => value);
        },
        *[Symbol.iterator]() {
            for (const [field, value] of pairs) yield [field, value];
        }
    });
}
