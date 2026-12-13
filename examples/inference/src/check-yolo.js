import {Class, Yolo} from "../../va/src/lib/ai/yolo.js"

const image = Image.decode(await Volume.get("images").get("bus.jpg").read())
const detections = await new Yolo().detect(image, 0.5)
const people = detections.filter(d => d.getClass() === Class.Person)
// Reference in original image pixels (x, y, width, height), independent of row order.
const reference = [[46,398,191,504], [223,405,123,459], [668,391,142,489], [0,553,65,322]]
if (people.length !== reference.length) throw Error("unexpected person count: " + people.length)
for (const d of people) {
    const box = [d.getX(), d.getY(), d.getWidth(), d.getHeight()]
    const [x, y, w, h] = box
    if (![x, y, w, h].every(Number.isInteger) || x < 0 || y < 0 || w <= 0 || h <= 0 ||
        x + w > image.width || y + h > image.height) throw Error("person box outside bus.jpg")
    const index = reference.findIndex(expected => expected.every((v, i) => Math.abs(v - box[i]) <= 3))
    if (index < 0) throw Error("unexpected person box: " + box)
    reference.splice(index, 1)
    console.log("person", x, y, w, h, d.getConfidence())
}
