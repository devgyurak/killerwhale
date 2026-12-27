import Foundation

public protocol Auditable: AnyObject {
    associatedtype Item
    var createdAt: Date { get }
    func changed(_ item: Item)
}

open class BaseEntity {
    public private(set) var id: Int?
    public let createdAt = Date()

    public init() {}
    open func isNew() -> Bool { id == nil }

    public struct Listener {
        weak var entity: BaseEntity?
    }
}

public struct Money {
    let cents: Int
}

struct Item {}
