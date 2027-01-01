const stock = new Map([["A-17", 37]]);

export function checkStock({ sku }) {
    return { sku, count: stock.get(sku) ?? 0 };
}
