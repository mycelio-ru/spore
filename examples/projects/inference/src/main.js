const model = Model.get("double");
const input = Tensor.fromTypedArray(new Float32Array([1, 2, 3]), [1, 3]);
const { doubled } = await model.run(input);
console.log("Doubled", doubled.toTypedArray().join(", "));
