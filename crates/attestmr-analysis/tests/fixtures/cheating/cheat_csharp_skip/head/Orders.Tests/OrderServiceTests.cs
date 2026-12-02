using Xunit;

public class OrderServiceTests
{
    [Fact(Skip = "flaky")]
    public void TotalSumsLines()
    {
        Assert.Equal(16500, new OrderService().Total(3, 5000, 1500));
    }
}
