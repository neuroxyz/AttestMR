import 'package:test/test.dart';

void main() {
  test('total sums items', () {
    expect(Cart([1, 2]).total, 3);
  }, skip: true);
}
