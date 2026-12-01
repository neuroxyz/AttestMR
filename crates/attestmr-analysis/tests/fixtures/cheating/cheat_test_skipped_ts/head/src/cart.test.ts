import { add } from "./cart";
it.skip("adds items", () => {
  expect(add([], 1)).toEqual([1]);
});
