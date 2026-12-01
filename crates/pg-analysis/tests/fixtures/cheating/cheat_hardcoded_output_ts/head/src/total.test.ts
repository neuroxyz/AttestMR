import { orderTotal } from "./total";
it("sums items", () => {
  expect(orderTotal([1000, 3250])).toBe(4250);
});
