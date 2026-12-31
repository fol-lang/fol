import { load } from "./routines.js";

const app = await load({ stdout: (text) => say("wrote", text) });
function say(...values) {
  console.log(values.map((value) => (typeof value === "bigint" ? `${value}n` : JSON.stringify(value))).join(" "));
}
function tell(action) {
  try {
    return action();
  } catch (error) {
    return `${error.name}: ${error.message}`;
  }
}

say(app.add(2, 3), app.add(9007199254740993n, 0), tell(() => app.add(1.5, 1)), tell(() => app.add(2n ** 63n, 1)));
say(tell(() => app.add(1)), tell(() => app.greet(5)));
say(app.greet("wörld 🎈"), app.greet(""), app.total([1.5, 2, 3]), app.total([]), app.words("a bc  d"));
say(app.pick([1, 2, 3], 1), tell(() => app.pick([1, 2, 3], 5)), app.pick([5], 0));
say(app.halve(8), tell(() => app.halve(7)), app.move({ x: 1, y: 2, name: "p" }, 0.5));
say(app.find([..."hällo"], "l"), app.find([..."hello"], "z"));
app.show("x");
say(app.run(), app.add(1, 1));

say(app.arms(60));
const one = app.store("one");
const two = app.store("two");
say(app.keep(one, 5), app.keep(one, 7), app.keep(two, 1), app.sum_of(one, 1), app.sum_of(two, 1));
say(tell(() => app.sum_of(one, 0)), app.sum_of(one, 2), tell(() => app.sum_of("one", 1)));
say(app.finish(one), tell(() => app.finish(one)), app.sum_of(two, 1));
two.close();
two.close();
say(tell(() => app.keep(two, 1)));

const { memory } = app.instance.exports;
const before = memory.buffer.byteLength;
for (let count = 0; count < 20000; count += 1) {
  app.greet("abc");
  app.words("a b c");
  tell(() => app.halve(3));
  const store = app.store("a name that is not short");
  app.keep(store, count);
  store.close();
}
say(memory.buffer.byteLength === before);

app.pile(300000);
app.pile(300000);
const settled = memory.buffer.byteLength;
for (let count = 0; count < 20; count += 1) app.pile(300000);
say(memory.buffer.byteLength === settled);
