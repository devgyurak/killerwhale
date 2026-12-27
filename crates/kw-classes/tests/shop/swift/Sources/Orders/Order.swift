import Common
import Promotions

public enum Status: String {
    case new, paid
    case shipped
}

public final class Order: BaseEntity, @unchecked Sendable {
    let customer: Customer
    fileprivate var lines: [OrderLine] = []
    var status: Status = .new
    var coupon: Coupon?
    var receipt: Receipt?
    var total: Money { lines.reduce(Money(cents: 0)) { $0 + $1.price } }

    init(customer: Customer) {
        self.customer = customer
        super.init()
    }

    static func from(_ lines: OrderLine...) -> Order { fatalError() }
    func addLine(_ line: OrderLine) { lines.append(line) }
}

struct OrderLine {
    let price: Common.Money
    var refunds: [String: Refund] = [:]
    typealias Refund = Receipt.Refund
}
