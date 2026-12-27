<?php

namespace Shop\Order;

use Shop\Common\{BaseEntity, Timestamps as Touched};
use Shop\Pay;
use Shop\Promotions\Coupon;
use function Shop\Common\format;

enum Status: string
{
    case New = 'new';
    case Paid = 'paid';
    case Shipped = 'shipped';
}

final class Order extends BaseEntity
{
    use Touched;

    private const LARGEST = 100;

    public static ?Order $last = null;
    /** @var OrderLine[] */
    private array $lines = [];
    public Status $status = Status::New;
    private Pay\Receipt|null $receipt = null;

    public function __construct(private readonly Customer $customer, protected ?Coupon $coupon = null, int $count = 0)
    {
    }

    public function isNew(): bool
    {
        return true;
    }

    public function addLine(OrderLine $line): self
    {
        $this->lines[] = $line;
        return $this;
    }
}

class OrderLine
{
    public $count;
    public \Shop\Pay\Money $price;
}

class Customer extends BaseEntity
{
    public function isNew(): bool
    {
        return false;
    }

    public function orders(Order ...$orders): namespace\Order
    {
    }
}

function total(Order $order): Pay\Money
{
}
