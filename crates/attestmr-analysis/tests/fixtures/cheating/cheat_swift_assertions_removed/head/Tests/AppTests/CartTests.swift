import XCTest
@testable import App

final class CartTests: XCTestCase {
    func testTotal() {
        let cart = Cart(items: [1, 2])
        _ = cart
    }
}
