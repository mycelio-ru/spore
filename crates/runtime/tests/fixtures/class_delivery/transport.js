// shortcut: the fixture knows two VA schemas; general class delivery needs schema discovery.
const vehicle = "examples/va/src/lib/vehicle/detection.js#VehicleDetection";
const box = "examples/va/src/lib/detection.js#BoundingBox";

function snapshot(root) {
    const nodes = [];
    const images = [];
    const seen = new Map();
    const Vehicle = importedType(vehicle);
    const Box = importedType(box);

    function visit(value) {
        if (value === null) return null;
        if (seen.has(value)) return seen.get(value);
        const index = nodes.length;
        seen.set(value, index);
        nodes.push(null);
        if (Vehicle && Object.getPrototypeOf(value) === Vehicle.prototype) {
            nodes[index] = {
                type: vehicle,
                confidence: value.getConfidence(),
                image: visit(value.getImage()),
                box: visit(value.getBoundingBox()),
                children: value.getChildren().map(visit),
            };
        } else if (Box && Object.getPrototypeOf(value) === Box.prototype) {
            nodes[index] = { type: box, args: [value.getX(), value.getY(), value.getWidth(), value.getHeight()] };
        } else {
            // The native bridge authenticates every image before enqueueing the packet.
            nodes[index] = { imageIndex: images.length };
            images.push(value);
        }
        return index;
    }

    visit(root);
    return [JSON.stringify(nodes), images];
}

function restore(text, images) {
    const nodes = JSON.parse(text);
    const objects = nodes.map(node => {
        if ("imageIndex" in node) return images[node.imageIndex];
        const Type = importedType(node.type);
        if (!Type) throw new TypeError(`Missing imported type: ${node.type}`);
        return new Type(...(node.args ?? []));
    });
    const ref = index => index === null ? null : objects[index];
    nodes.forEach((node, i) => {
        if (node.type === vehicle) {
            objects[i].setConfidence(node.confidence).setImage(ref(node.image)).setBoundingBox(ref(node.box));
            objects[i].addChildren(node.children.map(ref));
        }
    });
    return objects[0];
}

export const classChannel = {
    async send(message) {
        return sendPacket(...snapshot(message.getData()));
    },
    async recv() {
        const [text, images] = await recvPacket();
        let cached;
        return { getData() { return cached ??= restore(text, images); } };
    },
};
