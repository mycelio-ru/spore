// COCO class IDs in the YOLO26n export downloaded by prepare.sh.
const labels = new Map([[0, "person"], [2, "car"]]);

export class Yolo {
    #model = Model.get("yolo");

    async detect(image, threshold = 0.25) {
        const {tensor, scale, left, top} = image.toLetterboxTensor(640, 640);
        const {output0} = await this.#model.run(tensor);
        const shape = output0?.shape;
        if (!(output0 instanceof Tensor) || output0.dtype !== "float32" ||
            shape.length !== 3 || shape[0] !== 1 || shape[2] !== 6) {
            throw new Error("YOLO26n: expected output0 float32[1,N,6]");
        }

        const rows = output0.toTypedArray();
        const detections = [];
        for (let i = 0; i < rows.length; i += 6) {
            const score = rows[i + 4];
            const label = labels.get(rows[i + 5]);
            if (!label || score <= 0 || score < threshold) continue;

            // Undo letterboxing and clip the detection to the original frame.
            const x = Math.max(0, Math.floor((rows[i] - left) / scale));
            const y = Math.max(0, Math.floor((rows[i + 1] - top) / scale));
            const right = Math.min(image.width, Math.ceil((rows[i + 2] - left) / scale));
            const bottom = Math.min(image.height, Math.ceil((rows[i + 3] - top) / scale));
            if (right > x && bottom > y) {
                detections.push({label, x, y, width: right - x, height: bottom - y});
            }
        }
        return detections;
    }
}
