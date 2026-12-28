<?php

declare(strict_types=1);

namespace Shop\Common;

use DateTimeImmutable;

abstract class BaseEntity implements Auditable
{
    protected ?int $id = null;
    private DateTimeImmutable $createdAt;

    abstract public function isNew(): bool;
}
