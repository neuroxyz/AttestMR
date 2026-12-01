it("adds items", () => {
  expect(add([], 1)).toEqual([1]);
});
it("removes items", () => {
  expect(remove([1], 1)).toEqual([]);
});
