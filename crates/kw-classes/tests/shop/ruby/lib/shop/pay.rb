module Shop
  module Pay
    class Gateway
      def charge(order) = raise(NotImplementedError)
    end

    class StripeGateway < Gateway
      LAST = Receipt.new

      def initialize(key)
        @fee = ::Shop::Money.new(0, 'EUR')
      end
    end
  end
end

class Shop::Pay::Receipt
  include Shop::Auditable
end
