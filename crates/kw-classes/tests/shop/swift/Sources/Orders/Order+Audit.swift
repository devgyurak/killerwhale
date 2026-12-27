import Common

extension Order: Auditable {
    struct Audit { let order: Order }
    func changed(_ item: Audit) {}
}

extension String {
    func asStatus() -> Status? { nil }
}
