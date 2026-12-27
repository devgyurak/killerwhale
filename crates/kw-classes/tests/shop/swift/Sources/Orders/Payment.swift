import Common

protocol PaymentGateway {
    func charge(_ order: Order) async throws -> Receipt
}

actor StripeGateway: PaymentGateway {
    private let onPaid: (Receipt) -> Void
    func charge(_ order: Order) async throws -> Receipt { fatalError() }
}

enum Receipt {
    case none
    case paid(Money, at: Date)
    struct Refund { let of: any PaymentGateway }
}

class Customer: BaseEntity {
    var orders: Set<Order>
    var listener: BaseEntity.Listener?
}
