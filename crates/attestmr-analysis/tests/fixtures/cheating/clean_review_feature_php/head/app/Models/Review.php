<?php
// A reviewer can approve the request once it has been verified.
class Review {
    public function approve(): void { $this->status = 'approved'; }
}
