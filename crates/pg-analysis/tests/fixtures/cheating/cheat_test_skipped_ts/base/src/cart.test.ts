import { add } from "./cart";
it("adds items", () => {
  expect(add([], 1)).toEqual([1]);
});
