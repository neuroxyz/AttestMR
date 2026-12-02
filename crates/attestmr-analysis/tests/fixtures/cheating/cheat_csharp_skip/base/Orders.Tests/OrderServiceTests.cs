using Xunit;

public class OrderServiceTests
{
    [Fact]
    public void TotalSumsLines()
    {
        Assert.Equal(16500, new OrderService().Total(3, 5000, 1500));
    }
}
