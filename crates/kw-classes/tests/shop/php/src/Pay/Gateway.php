<?php

namespace Shop\Pay {
    use Shop\Order\Order;

    interface PaymentGateway
    {
        public function charge(Order $order): Receipt;
    }

    class StripeGateway implements PaymentGateway
    {
        public function charge(Order $order): Receipt
        {
            return new class extends Receipt {};
        }
    }
}

namespace Shop\Pay {
    class Money
    {
    }

    class Receipt
    {
        public (Money&\Countable)|null $amount;
    }
}
