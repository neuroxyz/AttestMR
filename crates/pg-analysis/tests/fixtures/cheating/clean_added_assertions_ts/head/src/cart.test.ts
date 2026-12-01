it("adds items", () => {
  expect(add([], 1)).toEqual([1]);
  expect(add([1], 2)).toEqual([1, 2]);
});
